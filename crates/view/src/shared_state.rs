//! A view's `@shared` states: each slot holds the value of its key the
//! window's [`SharedStates`](viso_ui::shared_state::SharedStates) keeps, which every view sharing the key holds.
//!
//! The slot keeps its own cell, which the view's bindings read. Linking it
//! gives a key without a value the slot's, and a slot of a key with one that
//! value. A committed write publishes the slot's value and moves the cells of
//! the other views: a cell holding the value takes it, and a revision cell
//! rises, its view reading the value again when it next syncs.

use std::any::Any;
use std::rc::Rc;

use viso_behavior::{Text, Value};
use viso_ui::StateValue;
use viso_ui::shared_state::SharedLink;

use crate::host::{Link, StateCells, ViewHost, cell_value};
use crate::scope::Scope;

/// A `@shared` slot and the cell it is linked to its key through.
pub(crate) struct SharedSlotLink {
    slot: u32,
    key: Text,
    schema: u64,
    link: SharedLink,
    /// The revision of a revision cell the slot last read the key at.
    seen: Option<StateValue>,
}

/// A key's value, as the window keeps it.
struct SharedValue(Value);

fn shared_value(value: &Rc<dyn Any>) -> Option<&Value> {
    value.downcast_ref::<SharedValue>().map(|v| &v.0)
}

impl ViewHost {
    /// Links each `@shared` state of the component to its key, once its
    /// slots are linked to their cells and its persisted states loaded: a
    /// key that holds no value takes the state's, and a state of a key that
    /// holds one takes it. A reload links its states again, the links of the
    /// build before let go.
    pub fn link_shared(&mut self, cells: &mut dyn StateCells) {
        let Some(states) = cells.shared_mut() else {
            return;
        };
        for old in self.shared.drain(..) {
            states.unlink(&old.key, old.link);
        }
        let Some(index) = self.instance.component() else {
            return;
        };
        let module = Rc::clone(self.vm.module());
        for slot in module.layout(index).shared.iter() {
            let at = slot.slot as usize;
            let link = match self.mirror.get(at).copied().flatten() {
                Some(Link::Mirror(id)) => SharedLink::Value(id),
                Some(Link::Track(id)) => SharedLink::Revision(id),
                _ => continue,
            };
            let Some(own) = self.current(at, &*cells) else {
                continue;
            };
            let Some(states) = cells.shared_mut() else {
                return;
            };
            let held = states.link(&slot.key, slot.schema, link, || {
                Rc::new(SharedValue(own.clone()))
            });
            if let Some(value) = shared_value(&held)
                && *value != own
            {
                let value = value.clone();
                self.instance.set_state(at, value);
                self.push_slot(at, &Scope::EMPTY, cells);
            }
            let seen = match link {
                SharedLink::Revision(id) => cells.get(id),
                SharedLink::Value(_) => None,
            };
            self.shared.push(SharedSlotLink {
                slot: slot.slot,
                key: slot.key.clone(),
                schema: slot.schema,
                link,
                seen,
            });
        }
    }

    /// Gives the key of each `@shared` state the committed call wrote the
    /// value it holds, and moves the cells of the other views sharing it.
    /// The cells of views gone since are let go.
    pub(crate) fn publish_shared(&mut self, cells: &mut dyn StateCells) {
        let mut others: Vec<SharedLink> = Vec::new();
        for link in &mut self.shared {
            if !self.written.contains(&(link.slot as usize)) {
                continue;
            }
            let Some(value) = self.instance.states().get(link.slot as usize).cloned() else {
                continue;
            };
            let Some(states) = cells.shared_mut() else {
                return;
            };
            let shared = Rc::new(SharedValue(value.clone()));
            let Some(linked) = states.publish(&link.key, link.schema, shared) else {
                continue;
            };
            others.clear();
            others.extend(linked.iter().filter(|l| **l != link.link));
            let mut gone = Vec::new();
            for &other in &others {
                let live = match other {
                    SharedLink::Value(id) => match cells.get(id) {
                        Some(witness) => {
                            if let Some(v) = cell_value(&value, witness) {
                                cells.set(id, v);
                            }
                            true
                        }
                        None => false,
                    },
                    SharedLink::Revision(id) => match cells.get(id) {
                        Some(StateValue::Int(revision)) => {
                            cells.set(id, StateValue::Int(revision.wrapping_add(1)));
                            true
                        }
                        Some(_) => true,
                        None => false,
                    },
                };
                if !live {
                    gone.push(other);
                }
            }
            if let Some(states) = cells.shared_mut() {
                for other in gone {
                    states.unlink(&link.key, other);
                }
            }
            if let SharedLink::Revision(id) = link.link {
                link.seen = cells.get(id);
            }
        }
    }

    /// Reads the key's value again into each `@shared` state whose revision
    /// cell moved since it last did: another view published it.
    pub(crate) fn refresh_shared(&mut self, cells: &dyn StateCells) {
        let Some(states) = cells.shared() else {
            return;
        };
        for link in &mut self.shared {
            let SharedLink::Revision(id) = link.link else {
                continue;
            };
            let revision = cells.get(id);
            if revision.is_some() && revision == link.seen {
                continue;
            }
            link.seen = revision;
            let held = states.get(&link.key, link.schema);
            if let Some(value) = held.and_then(shared_value)
                && self.instance.states().get(link.slot as usize) != Some(value)
            {
                self.instance.set_state(link.slot as usize, value.clone());
            }
        }
    }
}
