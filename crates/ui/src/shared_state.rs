//! The values a window's `@shared` states hold.
//!
//! Every view of the window declaring a state `@shared` under one key holds
//! one value: the first view to link gives the key its value, the others
//! take it, and a write any of them commits reaches the cell each of them
//! binds the state through. The store does not look into the values; the
//! behavior runtime puts them here and reads them back.

use std::any::Any;
use std::collections::HashMap;
use std::rc::Rc;

use crate::{StateId, StateStore};

/// The cell a view binds a shared state through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedLink {
    /// A cell holding the value itself: a write sets it.
    Value(StateId),
    /// A cell holding a revision of a value only the view's instance holds:
    /// a write raises it, and the view reads the key's value again.
    Revision(StateId),
}

/// A key's value, the hash of its type's schema and the cells linked to it.
struct Entry {
    value: Rc<dyn Any>,
    schema: u64,
    links: Vec<SharedLink>,
}

/// The values of a window's `@shared` states, by key. A key keeps its value
/// while the window lives, so a view mounted again takes it up.
#[derive(Default)]
pub struct SharedStates {
    entries: HashMap<Box<str>, Entry>,
}

impl SharedStates {
    /// The value `key` holds when it holds one of type `schema`.
    pub fn get(&self, key: &str, schema: u64) -> Option<&Rc<dyn Any>> {
        self.entries
            .get(key)
            .filter(|entry| entry.schema == schema)
            .map(|entry| &entry.value)
    }

    /// Links `link`, a view's cell of a state of type `schema`, to `key`, and
    /// returns the value the key holds. A key holding no value, or one of
    /// another type, takes `value()`, its view's own; the cells linked to a
    /// value of another type are dropped.
    pub fn link(
        &mut self,
        key: &str,
        schema: u64,
        link: SharedLink,
        value: impl FnOnce() -> Rc<dyn Any>,
    ) -> Rc<dyn Any> {
        let entry = match self.entries.get_mut(key) {
            Some(entry) if entry.schema == schema => entry,
            _ => {
                let entry = Entry {
                    value: value(),
                    schema,
                    links: Vec::new(),
                };
                self.entries.insert(key.into(), entry);
                self.entries.get_mut(key).expect("just inserted")
            }
        };
        if !entry.links.contains(&link) {
            entry.links.push(link);
        }
        Rc::clone(&entry.value)
    }

    /// Unlinks `link` from `key`; the key keeps its value.
    pub fn unlink(&mut self, key: &str, link: SharedLink) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.links.retain(|l| *l != link);
        }
    }

    /// Gives `key` the value `value` of type `schema`, as a view committing a
    /// write does, and returns the cells linked to it, for the caller to set
    /// or raise; `None`, keeping the value, when the key holds another type.
    pub fn publish(&mut self, key: &str, schema: u64, value: Rc<dyn Any>) -> Option<&[SharedLink]> {
        let entry = self.entries.get_mut(key)?;
        if entry.schema != schema {
            return None;
        }
        entry.value = value;
        Some(&entry.links)
    }
}

impl StateStore {
    /// The values of the window's `@shared` states.
    pub fn shared(&self) -> &SharedStates {
        &self.shared
    }

    /// The values of the window's `@shared` states, to link and publish.
    pub fn shared_mut(&mut self) -> &mut SharedStates {
        &mut self.shared
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StateValue;

    fn int(value: &Rc<dyn Any>) -> i64 {
        *value.downcast_ref::<i64>().unwrap()
    }

    #[test]
    fn the_first_view_gives_the_key_its_value_and_the_others_take_it() {
        let mut states = StateStore::new();
        let (a, b) = (
            states.alloc(StateValue::Int(0)),
            states.alloc(StateValue::Int(0)),
        );
        let shared = states.shared_mut();
        let first = shared.link("cart", 7, SharedLink::Revision(a), || Rc::new(3_i64));
        assert_eq!(int(&first), 3);
        let second = shared.link("cart", 7, SharedLink::Revision(b), || Rc::new(9_i64));
        assert_eq!(int(&second), 3, "the second view takes the key's value");
        let links = shared.publish("cart", 7, Rc::new(5_i64)).unwrap();
        assert_eq!(links, [SharedLink::Revision(a), SharedLink::Revision(b)]);
        assert_eq!(int(shared.get("cart", 7).unwrap()), 5);
    }

    #[test]
    fn a_key_holds_one_type() {
        let mut states = StateStore::new();
        let (a, b) = (
            states.alloc(StateValue::Int(0)),
            states.alloc(StateValue::Int(0)),
        );
        let shared = states.shared_mut();
        shared.link("cart", 7, SharedLink::Value(a), || Rc::new(3_i64));
        // A build declaring the key at another type takes it over.
        let taken = shared.link("cart", 8, SharedLink::Value(b), || Rc::new(1_i64));
        assert_eq!(int(&taken), 1);
        assert!(shared.get("cart", 7).is_none());
        // The view still of the old type publishes nothing.
        assert!(shared.publish("cart", 7, Rc::new(4_i64)).is_none());
        assert_eq!(
            shared.publish("cart", 8, Rc::new(2_i64)).unwrap(),
            [SharedLink::Value(b)]
        );
    }

    #[test]
    fn a_key_keeps_its_value_once_its_views_unlink() {
        let mut states = StateStore::new();
        let a = states.alloc(StateValue::Int(0));
        let shared = states.shared_mut();
        shared.link("cart", 7, SharedLink::Value(a), || Rc::new(3_i64));
        shared.publish("cart", 7, Rc::new(6_i64));
        shared.unlink("cart", SharedLink::Value(a));
        let again = shared.link("cart", 7, SharedLink::Value(a), || Rc::new(0_i64));
        assert_eq!(int(&again), 6);
    }
}
