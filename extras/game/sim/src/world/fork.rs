//! A world a worker runs `.vs` hooks over beside the game's: a fork of the
//! game's store with its tick and the cells the hooks read, and taking back
//! what they wrote.

use alloc::rc::Rc;
use alloc::sync::Arc;

use super::GameWorld;
use super::records::Records;
use crate::storage::{ComponentId, EventId};

impl GameWorld {
    /// Makes this world a fork of `main` as it is, for hooks of the phase
    /// `main` runs: its store, tick, phase, random state and the cells its
    /// queries read, and its records when it bound others since the last.
    /// Each world stays on its own thread's values: the records are copied.
    pub(crate) fn fork_from(&self, main: &GameWorld) {
        self.store.borrow_mut().clone_from(&main.store.borrow());
        self.tick.set(main.tick.get());
        self.phase.set(main.phase.get());
        self.rng.set(main.rng.get());
        self.skipped.set(0);
        self.event_ticks.set(main.event_ticks.get());
        self.activity.set(main.activity.get());
        self.cell_size.set(main.cell_size.get());
        self.confirmed.set(main.confirmed.get());
        self.history_from.set(main.history_from.get());
        let bound = main.bound.borrow();
        let same = match (&*self.bound.borrow(), &*bound) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        };
        if !same {
            let records = main.records.borrow();
            *self.records.borrow_mut() = Records {
                components: (records.components.iter())
                    .map(|(c, r)| (*c, Rc::new((**r).clone())))
                    .collect(),
                events: (records.events.iter())
                    .map(|(e, r)| (*e, Rc::new((**r).clone())))
                    .collect(),
                kernels: records.kernels.clone(),
                variants: records.variants,
            };
            self.bound.borrow_mut().clone_from(&bound);
            self.kernels.borrow_mut().clear();
            self.templates.borrow_mut().clear();
        }
        self.rebind_commands();
    }

    /// Takes from `side`, a [fork](Self::fork_from) whose hooks wrote only
    /// the components `components` and sent only the events `events`, as
    /// writers `writers`: those columns and queues, the components they
    /// began tracking, the writers' commands and the commands skipped. This
    /// world's buffers of those writers hold no command. `side` lets go of
    /// its store.
    pub(crate) fn take_from(
        &self,
        side: &GameWorld,
        components: &[ComponentId],
        events: &[EventId],
        writers: &[usize],
    ) {
        {
            let mut store = self.store.borrow_mut();
            let mut fork = side.store.borrow_mut();
            store.take_writes(&fork, components, events);
            fork.release_fork();
        }
        let mut theirs = side.commands.borrow_mut();
        for &w in writers {
            let Some(from) = theirs.get_mut(w).filter(|c| !c.is_empty()) else {
                continue;
            };
            let mut mine = self.commands.borrow_mut();
            if mine.len() <= w {
                let store = self.store.borrow();
                let n = mine.len();
                mine.extend((n..=w).map(|w| store.commands(w as u32)));
            }
            debug_assert!(mine[w].is_empty(), "a writer's commands run on one side");
            mine[w].trade(from);
        }
        self.skipped.set(self.skipped.get() + side.skipped.get());
    }

    /// Adds to `components` and `events` the store ids of the records
    /// `keys` names, each by its derive and key: false when one is not
    /// bound.
    pub(crate) fn record_ids(
        &self,
        keys: &[(viso_behavior::Text, u32)],
        components: &mut alloc::vec::Vec<ComponentId>,
        events: &mut alloc::vec::Vec<EventId>,
    ) -> bool {
        let records = self.records.borrow();
        for (derive, key) in keys {
            let key = *key as usize;
            if &**derive == super::records::COMPONENT_DERIVE {
                match records.components.get(key) {
                    Some((c, _)) if !components.contains(c) => components.push(*c),
                    Some(_) => {}
                    None => return false,
                }
            } else {
                match records.events.get(key) {
                    Some((e, _)) if !events.contains(e) => events.push(*e),
                    Some(_) => {}
                    None => return false,
                }
            }
        }
        true
    }

    /// Whether writer `writer` has no command waiting for the commit.
    pub(crate) fn commands_empty(&self, writer: usize) -> bool {
        self.commands
            .borrow()
            .get(writer)
            .is_none_or(|c| c.is_empty())
    }
}
