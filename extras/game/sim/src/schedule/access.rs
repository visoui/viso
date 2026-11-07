//! Access sets: what a system reads and writes of the store, from which the
//! scheduler decides what may run side by side.

use alloc::vec::Vec;

use crate::storage::{ComponentId, EventId, ResourceId};

/// A set of small ids, as bits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Bits(Vec<u64>);

impl Bits {
    fn insert(&mut self, i: u32) {
        let (w, b) = ((i / 64) as usize, i % 64);
        if self.0.len() <= w {
            self.0.resize(w + 1, 0);
        }
        self.0[w] |= 1 << b;
    }

    fn contains(&self, i: u32) -> bool {
        self.0
            .get((i / 64) as usize)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    /// The first id in both, if any.
    fn common(&self, other: &Bits) -> Option<u32> {
        self.0
            .iter()
            .zip(&other.0)
            .enumerate()
            .find_map(|(w, (a, b))| {
                let both = a & b;
                (both != 0).then(|| w as u32 * 64 + both.trailing_zeros())
            })
    }

    fn union(&mut self, other: &Bits) {
        if self.0.len() < other.0.len() {
            self.0.resize(other.0.len(), 0);
        }
        for (a, b) in self.0.iter_mut().zip(&other.0) {
            *a |= b;
        }
    }
}

/// What a system reads and writes: components, resources, the events it
/// reads and sends, whether it changes structure, or everything.
///
/// Structural commands wait for the phase's commit point, so they conflict
/// with nothing inside the phase: `structure` only says the system has a
/// command buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    reads: Bits,
    writes: Bits,
    resource_reads: Bits,
    resource_writes: Bits,
    event_reads: Bits,
    event_sends: Bits,
    structure: bool,
    exclusive: bool,
    /// The first clash between two parts of one system: two parameters, or
    /// two parts of one query, that would alias.
    clash: Option<Conflict>,
}

/// Why two systems cannot run side by side: the first datum one writes and
/// the other reads or writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conflict {
    Component(ComponentId),
    Resource(ResourceId),
    Event(EventId),
    /// One of them takes the whole store.
    Exclusive,
    /// Two command buffers in one system.
    Commands,
}

impl Access {
    pub fn read(&mut self, c: ComponentId) -> &mut Access {
        self.reads.insert(c.0);
        self
    }

    pub fn write(&mut self, c: ComponentId) -> &mut Access {
        self.writes.insert(c.0);
        self
    }

    pub fn read_resource(&mut self, r: ResourceId) -> &mut Access {
        self.resource_reads.insert(r.0);
        self
    }

    pub fn write_resource(&mut self, r: ResourceId) -> &mut Access {
        self.resource_writes.insert(r.0);
        self
    }

    pub fn read_events(&mut self, e: EventId) -> &mut Access {
        self.event_reads.insert(e.0);
        self
    }

    /// Whether it reads events of any type, or everything.
    pub fn reads_events(&self) -> bool {
        self.exclusive || self.event_reads.0.iter().any(|&w| w != 0)
    }

    /// Sending appends in order: two senders of one event type conflict, as
    /// a sender and a reader do.
    pub fn send_events(&mut self, e: EventId) -> &mut Access {
        self.event_sends.insert(e.0);
        self
    }

    pub fn structure(&mut self) -> &mut Access {
        self.structure = true;
        self
    }

    /// The whole store: what a system whose access cannot be seen takes.
    pub fn exclusive(&mut self) -> &mut Access {
        self.exclusive = true;
        self
    }

    pub fn is_exclusive(&self) -> bool {
        self.exclusive
    }

    pub fn has_structure(&self) -> bool {
        self.structure
    }

    pub fn reads(&self, c: ComponentId) -> bool {
        self.reads.contains(c.0) || self.writes.contains(c.0)
    }

    pub fn writes(&self, c: ComponentId) -> bool {
        self.writes.contains(c.0)
    }

    /// Whether it writes any component.
    pub(crate) fn writes_any(&self) -> bool {
        self.writes.0.iter().any(|&w| w != 0)
    }

    pub fn writes_resource(&self, r: ResourceId) -> bool {
        self.resource_writes.contains(r.0)
    }

    pub fn sends(&self, e: EventId) -> bool {
        self.event_sends.contains(e.0)
    }

    /// Adds everything `other` accesses.
    pub fn extend(&mut self, other: &Access) {
        self.reads.union(&other.reads);
        self.writes.union(&other.writes);
        self.resource_reads.union(&other.resource_reads);
        self.resource_writes.union(&other.resource_writes);
        self.event_reads.union(&other.event_reads);
        self.event_sends.union(&other.event_sends);
        self.structure |= other.structure;
        self.exclusive |= other.exclusive;
        self.clash = self.clash.or(other.clash);
    }

    /// Adds a part of the same system, recording a clash with what it
    /// already holds: a write against a read or a write of one datum, two
    /// command buffers. One system's parts may alias nothing.
    pub fn extend_part(&mut self, part: &Access) {
        if self.clash.is_none() {
            self.clash = self
                .conflict(part)
                .or((self.structure && part.structure).then_some(Conflict::Commands));
        }
        self.extend(part);
    }

    /// The clash between two parts of the system, if any.
    pub fn clash(&self) -> Option<Conflict> {
        self.clash
    }

    /// Why `self` and `other` cannot run side by side, if they cannot.
    pub fn conflict(&self, other: &Access) -> Option<Conflict> {
        if self.exclusive || other.exclusive {
            return Some(Conflict::Exclusive);
        }
        let both = |w: &Bits, r: &Bits, w2: &Bits| w.common(r).or_else(|| w.common(w2));
        let component = both(&self.writes, &other.reads, &other.writes)
            .or_else(|| other.writes.common(&self.reads));
        if let Some(c) = component {
            return Some(Conflict::Component(ComponentId(c)));
        }
        let resource = both(
            &self.resource_writes,
            &other.resource_reads,
            &other.resource_writes,
        )
        .or_else(|| other.resource_writes.common(&self.resource_reads));
        if let Some(r) = resource {
            return Some(Conflict::Resource(ResourceId(r)));
        }
        let event = both(&self.event_sends, &other.event_reads, &other.event_sends)
            .or_else(|| other.event_sends.common(&self.event_reads));
        event.map(|e| Conflict::Event(EventId(e)))
    }

    pub fn conflicts(&self, other: &Access) -> bool {
        self.conflict(other).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_conflict_with_reads_and_writes_reads_do_not() {
        let (a, b, c) = (ComponentId(0), ComponentId(70), ComponentId(3));
        let mut reader = Access::default();
        reader.read(a).read(b);
        let mut other_reader = Access::default();
        other_reader.read(a);
        assert_eq!(reader.conflict(&other_reader), None);
        let mut writer = Access::default();
        writer.write(b).write(c);
        assert_eq!(reader.conflict(&writer), Some(Conflict::Component(b)));
        assert_eq!(writer.conflict(&reader), Some(Conflict::Component(b)));
        let mut sender = Access::default();
        sender.send_events(EventId(1)).structure();
        let mut sender2 = Access::default();
        sender2.send_events(EventId(1));
        assert_eq!(sender.conflict(&sender2), Some(Conflict::Event(EventId(1))));
        // Structure waits for the commit point.
        let mut spawner = Access::default();
        spawner.structure();
        assert!(!spawner.conflicts(&writer));
        let mut all = Access::default();
        all.exclusive();
        assert_eq!(all.conflict(&spawner), Some(Conflict::Exclusive));
    }
}
