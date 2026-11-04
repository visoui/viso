//! The component store: the entities, their tables and the component types,
//! changed only by committing [`Commands`].

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use viso_behavior::codec::{malformed, read_list, read_u32_varint, write_list};
use viso_ende::{DecodeError, Decoder, Encoder};

use super::command::{Commands, Op, PENDING_FLOOR, pending_writer, resolve};
use super::component::{Component, ComponentId, ComponentInfo, Field, FieldKind, FieldType, Token};
use super::event::{EventId, EventQueue, Moment};
use super::table::Table;
use crate::EntityId;

/// Where a live entity's row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Location {
    pub(crate) table: u32,
    pub(crate) row: u32,
}

/// The entity slots: each one's generation, whether it is alive and where
/// its row is, and the free slots, the last reused first.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Entities {
    pub(crate) generation: Vec<u32>,
    pub(crate) alive: Vec<bool>,
    pub(crate) location: Vec<Location>,
    pub(crate) free: Vec<u32>,
}

impl Entities {
    pub(crate) fn live(&self, id: EntityId) -> Option<Location> {
        let slot = id.index() as usize;
        (slot < self.generation.len()
            && self.alive[slot]
            && self.generation[slot] == id.generation())
        .then(|| self.location[slot])
    }

    /// The id the `k`th reservation since the commit takes: the slots the
    /// commit's [`allocate`](Self::allocate)s take, in order.
    pub(crate) fn reserve(&self, k: u32) -> Option<EntityId> {
        match self.free.len().checked_sub(1 + k as usize) {
            Some(i) => {
                let slot = self.free[i];
                Some(EntityId::new(
                    slot,
                    next_generation(self.generation[slot as usize]),
                ))
            }
            None => {
                let index = self.generation.len() + k as usize - self.free.len();
                u32::try_from(index).ok().map(|i| EntityId::new(i, 0))
            }
        }
    }

    /// Takes a slot: the last freed first, else a new one.
    fn allocate(&mut self) -> EntityId {
        match self.free.pop() {
            Some(slot) => {
                let g = &mut self.generation[slot as usize];
                *g = next_generation(*g);
                EntityId::new(slot, *g)
            }
            None => {
                let slot = self.generation.len() as u32;
                self.generation.push(0);
                self.alive.push(false);
                self.location.push(Location::default());
                EntityId::new(slot, 0)
            }
        }
    }
}

/// The generation after `g`: generations wrap below the ones pending ids
/// take.
fn next_generation(g: u32) -> u32 {
    let next = g.wrapping_add(1);
    if next >= PENDING_FLOOR { 0 } else { next }
}

static EPOCH: AtomicU64 = AtomicU64::new(1);

fn next_epoch() -> u64 {
    EPOCH.fetch_add(1, Ordering::Relaxed)
}

/// Why a component type does not register.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComponentConflict {
    pub name: String,
}

impl core::fmt::Display for ComponentConflict {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "the component `{}` is registered with other fields",
            self.name
        )
    }
}

/// Entities and their components, a table per set of components.
///
/// It changes only by [`commit`](Self::commit)ting [`Commands`]: what a
/// system wrote is applied writer by writer, each in issue order, so the
/// result depends on the writers' order alone. A command naming an entity no
/// longer alive at its commit is skipped and counted.
#[derive(Debug)]
pub struct ComponentStore {
    pub(crate) components: Vec<ComponentInfo>,
    pub(crate) tables: Vec<Table>,
    pub(crate) entities: Entities,
    pub(crate) events: Vec<EventQueue>,
    /// The table adding (`true`) or removing a component from a table
    /// reaches: a cache, rebuilt on demand.
    edges: BTreeMap<(u32, u32, bool), u32>,
    /// Which history of tables it is: a query matched against another
    /// starts over.
    pub(crate) epoch: u64,
    skipped: u64,
    /// The ids the last commit's pending spawns took, writer by writer in
    /// issue order, and the entities it despawned: not state.
    spawned: Vec<EntityId>,
    /// Where each writer's spawns start in `spawned`, by writer.
    spawn_start: Vec<u32>,
    despawned: Vec<EntityId>,
    /// The row a migration copies through, and its change ticks.
    scratch: Vec<Token>,
    scratch_ticks: Vec<u32>,
}

impl Default for ComponentStore {
    fn default() -> ComponentStore {
        ComponentStore::new()
    }
}

impl Clone for ComponentStore {
    fn clone(&self) -> ComponentStore {
        ComponentStore {
            components: self.components.clone(),
            tables: self.tables.clone(),
            entities: self.entities.clone(),
            events: self.events.clone(),
            edges: self.edges.clone(),
            epoch: next_epoch(),
            skipped: self.skipped,
            spawned: Vec::new(),
            spawn_start: Vec::new(),
            despawned: Vec::new(),
            scratch: Vec::new(),
            scratch_ticks: Vec::new(),
        }
    }
}

impl PartialEq for ComponentStore {
    fn eq(&self, other: &Self) -> bool {
        self.components == other.components
            && self.tables == other.tables
            && self.entities == other.entities
            && self.events == other.events
    }
}

impl ComponentStore {
    /// An empty store: no component type, and the empty table.
    pub fn new() -> ComponentStore {
        ComponentStore {
            components: Vec::new(),
            tables: alloc::vec![Table::new(Vec::new(), |_| Vec::new())],
            entities: Entities::default(),
            events: Vec::new(),
            edges: BTreeMap::new(),
            epoch: next_epoch(),
            skipped: 0,
            spawned: Vec::new(),
            spawn_start: Vec::new(),
            despawned: Vec::new(),
            scratch: Vec::new(),
            scratch_ticks: Vec::new(),
        }
    }

    /// Registers the component type `name` of `fields`, or finds the one
    /// registered so.
    ///
    /// # Errors
    ///
    /// `name` is registered with other fields.
    pub fn register(
        &mut self,
        name: &str,
        fields: &[(&str, FieldKind)],
    ) -> Result<ComponentId, ComponentConflict> {
        if let Some(at) = self.components.iter().position(|c| c.name == name) {
            let known = &self.components[at].fields;
            let same = known.len() == fields.len()
                && known
                    .iter()
                    .zip(fields)
                    .all(|((n, k), (m, l))| n == m && k == l);
            return if same {
                Ok(ComponentId(at as u32))
            } else {
                Err(ComponentConflict {
                    name: name.to_string(),
                })
            };
        }
        self.components.push(ComponentInfo {
            name: name.to_string(),
            fields: fields.iter().map(|&(n, k)| (n.to_string(), k)).collect(),
        });
        Ok(ComponentId(self.components.len() as u32 - 1))
    }

    /// Registers the Rust component `T`.
    ///
    /// # Errors
    ///
    /// Its name is registered with other fields.
    pub fn register_type<T: Component>(&mut self) -> Result<ComponentId, ComponentConflict> {
        self.register(T::NAME, T::FIELDS)
    }

    /// Registers the event type `name` of `fields`, or finds the one
    /// registered so.
    ///
    /// # Errors
    ///
    /// `name` is registered with other fields.
    pub fn register_event(
        &mut self,
        name: &str,
        fields: &[(&str, FieldKind)],
    ) -> Result<EventId, ComponentConflict> {
        if let Some(at) = self.events.iter().position(|e| e.info.name == name) {
            let known = &self.events[at].info.fields;
            let same = known.len() == fields.len()
                && known
                    .iter()
                    .zip(fields)
                    .all(|((n, k), (m, l))| n == m && k == l);
            return if same {
                Ok(EventId(at as u32))
            } else {
                Err(ComponentConflict {
                    name: name.to_string(),
                })
            };
        }
        self.events.push(EventQueue::new(ComponentInfo {
            name: name.to_string(),
            fields: fields.iter().map(|&(n, k)| (n.to_string(), k)).collect(),
        }));
        Ok(EventId(self.events.len() as u32 - 1))
    }

    /// Registers the Rust record `T` as an event type.
    ///
    /// # Errors
    ///
    /// Its name is registered with other fields.
    pub fn register_event_type<T: Component>(&mut self) -> Result<EventId, ComponentConflict> {
        self.register_event(T::NAME, T::FIELDS)
    }

    /// The event type named `name`.
    pub fn event(&self, name: &str) -> Option<EventId> {
        self.events
            .iter()
            .position(|e| e.info.name == name)
            .map(|at| EventId(at as u32))
    }

    /// The type of `event`.
    pub fn event_info(&self, event: EventId) -> &ComponentInfo {
        &self.events[event.0 as usize].info
    }

    /// The `event`s that landed in `[from, to)`, in landing order, each its
    /// tokens.
    pub fn events(
        &self,
        event: EventId,
        from: Moment,
        to: Moment,
    ) -> impl Iterator<Item = &[Token]> {
        self.events[event.0 as usize].between(from, to)
    }

    /// Whether an event landed before `before`.
    pub fn has_events_before(&self, before: Moment) -> bool {
        self.events
            .iter()
            .any(|q| q.landed.first().is_some_and(|&m| m < before))
    }

    /// Drops every event that landed before `before`.
    pub fn prune_events(&mut self, before: Moment) {
        for queue in &mut self.events {
            queue.prune(before);
        }
    }

    /// The component type named `name`.
    pub fn component(&self, name: &str) -> Option<ComponentId> {
        self.components
            .iter()
            .position(|c| c.name == name)
            .map(|at| ComponentId(at as u32))
    }

    /// The type of `component`.
    pub fn info(&self, component: ComponentId) -> &ComponentInfo {
        &self.components[component.0 as usize]
    }

    /// The field `name` of `component`, if it holds a `T`.
    pub fn field<T: FieldType>(&self, component: ComponentId, name: &str) -> Option<Field<T>> {
        let fields = &self.components.get(component.0 as usize)?.fields;
        let at = fields.iter().position(|(n, _)| n == name)?;
        (fields[at].1 == T::KIND).then(|| Field::new(component, at as u16))
    }

    /// Whether `id` names a live entity.
    pub fn is_alive(&self, id: EntityId) -> bool {
        self.entities.live(id).is_some()
    }

    /// The live entity count.
    pub fn len(&self) -> usize {
        self.tables.iter().map(Table::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The commands skipped because the entity they named was not alive, or
    /// lacked the component they wrote.
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Whether `id` holds `component`.
    pub fn has(&self, id: EntityId, component: ComponentId) -> bool {
        self.entities
            .live(id)
            .is_some_and(|at| self.tables[at.table as usize].find(component).is_some())
    }

    /// The value of `field` of `id`, if it is alive and holds it.
    pub fn get<T: FieldType>(&self, id: EntityId, field: Field<T>) -> Option<T> {
        let at = self.entities.live(id)?;
        let table = &self.tables[at.table as usize];
        let c = table.find(field.component)?;
        let column = &table.columns[table.span(c).start + usize::from(field.index)];
        // A column lent to a system writing it in place reads as absent.
        column.typed::<T>()?.get(at.row as usize).copied()
    }

    /// The tokens of `id`'s `component` into `out`, which it clears; whether
    /// it holds one.
    pub fn read(&self, id: EntityId, component: ComponentId, out: &mut Vec<Token>) -> bool {
        out.clear();
        let Some(at) = self.entities.live(id) else {
            return false;
        };
        let table = &self.tables[at.table as usize];
        let Some(c) = table.find(component) else {
            return false;
        };
        if table.columns[table.span(c)]
            .iter()
            .any(|col| col.len() != table.len())
        {
            return false;
        }
        out.extend(
            table.columns[table.span(c)]
                .iter()
                .map(|col| col.get(at.row as usize)),
        );
        true
    }

    /// The value of `id`'s Rust component `T`.
    pub fn get_type<T: Component>(&self, id: EntityId, component: ComponentId) -> Option<T> {
        let mut tokens = Vec::with_capacity(T::FIELDS.len());
        self.read(id, component, &mut tokens)
            .then(|| T::read(&tokens))
            .flatten()
    }

    /// The tick `id`'s `component` last changed.
    pub fn changed_at(&self, id: EntityId, component: ComponentId) -> Option<u32> {
        let at = self.entities.live(id)?;
        let table = &self.tables[at.table as usize];
        let c = table.find(component)?;
        table.changed[c].get(at.row as usize).copied()
    }

    /// Applies what every writer of `commands` wrote, writer by writer, each
    /// in issue order, at `at`: what changes is stamped with its tick, which
    /// wraps after 2^32, and the events land at it. Empties `commands`,
    /// keeping its buffers.
    pub fn commit(&mut self, commands: &mut Commands, at: Moment) {
        let tick = at.tick as u32;
        self.spawned.clear();
        self.spawn_start.clear();
        self.despawned.clear();
        for _ in 0..core::mem::take(&mut commands.reserved) {
            self.entities.allocate();
        }
        for buffer in &mut commands.buffers {
            // A writer's spawns take their slots before any of its commands
            // applies, so every pending id it wrote resolves up front.
            let base = self.spawned.len();
            self.spawn_start.push(base as u32);
            for _ in 0..buffer.spawned {
                let id = self.entities.allocate();
                self.spawned.push(id);
            }
            let ids = &self.spawned[base..];
            let writer = buffer.writer;
            for token in &mut buffer.tokens {
                if let Token::Entity(id) = token {
                    *id = resolve(ids, writer, *id);
                }
            }
            for op in &mut buffer.ops {
                op.resolve(|id| resolve(ids, writer, id));
            }
            let tokens = core::mem::take(&mut buffer.tokens);
            let bundles = core::mem::take(&mut buffer.bundles);
            for op in buffer.ops.drain(..) {
                self.apply(op, &tokens, &bundles, tick, at);
            }
            buffer.tokens = tokens;
            buffer.tokens.clear();
            buffer.bundles = bundles;
            buffer.bundles.clear();
            buffer.spawned = 0;
        }
    }

    /// The ids the last commit's pending spawns took, writer by writer,
    /// each in issue order: what the pending ids its writers were given
    /// became.
    pub fn spawned(&self) -> &[EntityId] {
        &self.spawned
    }

    /// What `id`, written before the last commit, names after it: the
    /// entity a pending spawn took, or `id` itself when it is not pending.
    /// A pending id the commit did not take names no entity.
    pub fn resolve_spawned(&self, id: EntityId) -> EntityId {
        let Some(writer) = pending_writer(id) else {
            return id;
        };
        let end = self.spawned.len();
        let at = |w: usize| self.spawn_start.get(w).map_or(end, |&s| s as usize);
        resolve(&self.spawned[at(writer)..at(writer + 1)], writer as u32, id)
    }

    /// The entities the last commit despawned, in order.
    pub fn despawned(&self) -> &[EntityId] {
        &self.despawned
    }

    /// The entity slots, live or free: an index below it may name one.
    pub fn slots(&self) -> usize {
        self.entities.generation.len()
    }

    fn apply(
        &mut self,
        op: Op,
        tokens: &[Token],
        bundles: &[(ComponentId, u32)],
        tick: u32,
        at: Moment,
    ) {
        match op {
            Op::Emit { event, start } => {
                let queue = &mut self.events[event.0 as usize];
                let start = start as usize;
                let end = start + queue.info.fields.len();
                queue.push(at, &tokens[start..end]);
            }
            Op::Spawn { id, bundle } => {
                let parts = &bundles[bundle.0 as usize..bundle.1 as usize];
                let mut table = 0u32;
                for &(c, _) in parts {
                    if self.tables[table as usize].find(c).is_none() {
                        table = self.edge(table, c, true);
                    }
                }
                let t = &mut self.tables[table as usize];
                let row = t.len();
                for (at, &c) in t.components.iter().enumerate() {
                    // The last value given for a component wins.
                    let start = parts
                        .iter()
                        .rev()
                        .find(|p| p.0 == c)
                        .map(|p| p.1)
                        .unwrap_or(0) as usize;
                    let span = t.offsets[at] as usize..t.offsets[at + 1] as usize;
                    for (k, column) in t.columns[span].iter_mut().enumerate() {
                        column.push(tokens[start + k]);
                    }
                    t.changed[at].push(tick);
                }
                t.entities.push(id);
                let slot = id.index() as usize;
                debug_assert_eq!(self.entities.generation[slot], id.generation());
                self.entities.alive[slot] = true;
                self.entities.location[slot] = Location {
                    table,
                    row: row as u32,
                };
            }
            Op::Despawn(id) => {
                let Some(at) = self.entities.live(id) else {
                    self.skipped += 1;
                    return;
                };
                self.remove_row(at);
                let slot = id.index() as usize;
                self.entities.alive[slot] = false;
                self.entities.free.push(id.index());
                self.despawned.push(id);
            }
            Op::Insert {
                id,
                component,
                start,
            } => {
                let Some(at) = self.entities.live(id) else {
                    self.skipped += 1;
                    return;
                };
                let n = self.components[component.0 as usize].fields.len();
                let value = &tokens[start as usize..start as usize + n];
                let table = &mut self.tables[at.table as usize];
                if let Some(c) = table.find(component) {
                    let span = table.span(c);
                    let mut changed = false;
                    for (column, &token) in table.columns[span].iter_mut().zip(value) {
                        changed |= column.set(at.row as usize, token);
                    }
                    if changed {
                        table.changed[c][at.row as usize] = tick;
                    }
                    return;
                }
                let to = self.edge(at.table, component, true);
                self.migrate(id, at, to, Some((component, value)), tick);
            }
            Op::Remove { id, component } => {
                let Some(at) = self.entities.live(id) else {
                    self.skipped += 1;
                    return;
                };
                if self.tables[at.table as usize].find(component).is_none() {
                    return;
                }
                let to = self.edge(at.table, component, false);
                self.migrate(id, at, to, None, tick);
            }
            Op::Set {
                id,
                component,
                field,
                token,
            }
            | Op::Add {
                id,
                component,
                field,
                token,
            } => {
                let add = matches!(op, Op::Add { .. });
                let Some(at) = self.entities.live(id) else {
                    self.skipped += 1;
                    return;
                };
                let table = &mut self.tables[at.table as usize];
                let Some(c) = table.find(component) else {
                    self.skipped += 1;
                    return;
                };
                let column = &mut table.columns[table.offsets[c] as usize + usize::from(field)];
                let row = at.row as usize;
                let token = if add {
                    sum(column.get(row), token)
                } else {
                    token
                };
                if column.set(row, token) {
                    table.changed[c][row] = tick;
                }
            }
        }
    }

    /// Removes the row at `at`, fixing the location of the entity moved
    /// into it.
    fn remove_row(&mut self, at: Location) {
        if let Some(moved) = self.tables[at.table as usize].swap_remove(at.row as usize) {
            self.entities.location[moved.index() as usize].row = at.row;
        }
    }

    /// Moves `id` from `at` to table `to`: the components both hold keep
    /// their values and change ticks; `added`, the one `to` adds, takes its
    /// value at this tick.
    fn migrate(
        &mut self,
        id: EntityId,
        at: Location,
        to: u32,
        added: Option<(ComponentId, &[Token])>,
        tick: u32,
    ) {
        let row = at.row as usize;
        let mut scratch = core::mem::take(&mut self.scratch);
        let mut ticks = core::mem::take(&mut self.scratch_ticks);
        scratch.clear();
        ticks.clear();
        {
            let from = &self.tables[at.table as usize];
            let target = &self.tables[to as usize];
            for &c in &target.components {
                match from.find(c) {
                    Some(f) => {
                        scratch.extend(from.columns[from.span(f)].iter().map(|col| col.get(row)));
                        ticks.push(from.changed[f][row]);
                    }
                    None => {
                        let (_, value) = added.expect("only the added component is new");
                        scratch.extend_from_slice(value);
                        ticks.push(tick);
                    }
                }
            }
        }
        let target = &mut self.tables[to as usize];
        let new_row = target.len() as u32;
        for (column, &token) in target.columns.iter_mut().zip(&scratch) {
            column.push(token);
        }
        for (changed, &t) in target.changed.iter_mut().zip(&ticks) {
            changed.push(t);
        }
        target.entities.push(id);
        self.scratch = scratch;
        self.scratch_ticks = ticks;
        self.remove_row(at);
        self.entities.location[id.index() as usize] = Location {
            table: to,
            row: new_row,
        };
    }

    /// The table `table` reaches by adding or removing `component`, made
    /// when none holds that set yet.
    fn edge(&mut self, table: u32, component: ComponentId, add: bool) -> u32 {
        if let Some(&to) = self.edges.get(&(table, component.0, add)) {
            return to;
        }
        let mut set = self.tables[table as usize].components.clone();
        match set.binary_search(&component) {
            Ok(at) if !add => {
                set.remove(at);
            }
            Err(at) if add => set.insert(at, component),
            _ => return table,
        }
        let to = match self.tables.iter().position(|t| t.components == set) {
            Some(at) => at as u32,
            None => {
                let components = &self.components;
                let fields = |c: ComponentId| {
                    components[c.0 as usize]
                        .fields
                        .iter()
                        .map(|&(_, k)| k)
                        .collect()
                };
                self.tables.push(Table::new(set, fields));
                self.tables.len() as u32 - 1
            }
        };
        self.edges.insert((table, component.0, add), to);
        to
    }

    /// Checks the tables and the slots agree.
    pub fn is_consistent(&self) -> bool {
        let e = &self.entities;
        let n = e.generation.len();
        if e.alive.len() != n || e.location.len() != n {
            return false;
        }
        if !self.tables.iter().all(Table::is_consistent)
            || !self.events.iter().all(EventQueue::is_consistent)
        {
            return false;
        }
        let mut live = 0;
        for (t, table) in self.tables.iter().enumerate() {
            if table
                .components
                .iter()
                .any(|c| c.0 as usize >= self.components.len())
            {
                return false;
            }
            for (row, &id) in table.entities.iter().enumerate() {
                let ok = e.live(id)
                    == Some(Location {
                        table: t as u32,
                        row: row as u32,
                    });
                if !ok {
                    return false;
                }
                live += 1;
            }
        }
        let mut free = alloc::vec![false; n];
        for &s in &e.free {
            let s = s as usize;
            if s >= n || free[s] || e.alive[s] {
                return false;
            }
            free[s] = true;
        }
        live == e.alive.iter().filter(|&&a| a).count() && (0..n).all(|s| e.alive[s] || free[s])
    }

    /// Writes the store canonically.
    pub fn encode(&self, enc: &mut Encoder) {
        write_list(enc, &self.components, |enc, c| {
            enc.write_str(&c.name);
            write_list(enc, &c.fields, |enc, (name, kind)| {
                enc.write_str(name);
                enc.write_u8(*kind as u8);
            });
        });
        write_list(enc, &self.tables, |enc, t| t.encode(enc));
        let e = &self.entities;
        write_list(enc, &e.generation, |enc, &g| enc.write_varint(u64::from(g)));
        write_list(enc, &e.alive, |enc, &a| enc.write_bool(a));
        write_list(enc, &e.location, |enc, l| {
            enc.write_varint(u64::from(l.table));
            enc.write_varint(u64::from(l.row));
        });
        write_list(enc, &e.free, |enc, &s| enc.write_varint(u64::from(s)));
        write_list(enc, &self.events, |enc, q| q.encode(enc));
    }

    /// Reads a store [`encode`](Self::encode) wrote, checking it agrees.
    ///
    /// # Errors
    ///
    /// The bytes are not a consistent store.
    pub fn decode(dec: &mut Decoder<'_>) -> Result<ComponentStore, DecodeError> {
        let components = read_list(dec, |d| {
            Ok(ComponentInfo {
                name: d.read_str()?.to_string(),
                fields: read_list(d, |d| {
                    let name = d.read_str()?.to_string();
                    let kind = FieldKind::from_u8(d.read_u8()?).ok_or_else(|| malformed(d))?;
                    Ok((name, kind))
                })?,
            })
        })?;
        let tables = read_list(dec, Table::decode)?;
        let entities = Entities {
            generation: read_list(dec, read_u32_varint)?,
            alive: read_list(dec, |d| d.read_bool())?,
            location: read_list(dec, |d| {
                Ok(Location {
                    table: read_u32_varint(d)?,
                    row: read_u32_varint(d)?,
                })
            })?,
            free: read_list(dec, read_u32_varint)?,
        };
        let events = read_list(dec, EventQueue::decode)?;
        let store = ComponentStore {
            components,
            tables,
            entities,
            events,
            edges: BTreeMap::new(),
            epoch: next_epoch(),
            skipped: 0,
            spawned: Vec::new(),
            spawn_start: Vec::new(),
            despawned: Vec::new(),
            scratch: Vec::new(),
            scratch_ticks: Vec::new(),
        };
        let kinds_agree = store.tables.iter().all(|t| {
            t.components.iter().enumerate().all(|(at, &c)| {
                store.components.get(c.0 as usize).is_some_and(|info| {
                    let span = t.offsets[at] as usize..t.offsets[at + 1] as usize;
                    span.len() == info.fields.len()
                        && t.columns[span]
                            .iter()
                            .zip(&info.fields)
                            .all(|(col, (_, k))| col.kind() == *k)
                })
            })
        });
        let empty_first = store
            .tables
            .first()
            .is_some_and(|t| t.components.is_empty());
        if !(empty_first && store.is_consistent() && kinds_agree) {
            return Err(malformed(dec));
        }
        Ok(store)
    }
}

/// `a + b`, of one numeric kind; `b` for any other.
fn sum(a: Token, b: Token) -> Token {
    match (a, b) {
        (Token::F32(a), Token::F32(b)) => Token::F32(a + b),
        (Token::F64(a), Token::F64(b)) => Token::F64(a + b),
        (Token::I64(a), Token::I64(b)) => Token::I64(a.wrapping_add(b)),
        (_, b) => b,
    }
}
