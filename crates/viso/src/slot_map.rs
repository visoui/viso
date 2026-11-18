//! Maps keyed by node slots: a node id, a paragraph slot, a worker job
//! number, a glyph of a loaded face, or the short text a span of the app's
//! own was shaped from. The
//! keys are the framework's and the app's, so they hash by one multiply per
//! word rather than by SipHash, which defends against keys an attacker picks
//! and costs more than the lookup it serves.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// A map whose keys are slot numbers.
pub(crate) type SlotMap<K, V> = HashMap<K, V, BuildHasherDefault<SlotHasher>>;

/// A set whose keys are slot numbers.
pub(crate) type SlotSet<K> = std::collections::HashSet<K, BuildHasherDefault<SlotHasher>>;

/// Folds each word of a key in with a rotate, an xor and a multiply by an odd
/// constant: the low bits keep the slot's spread, the multiply carries it
/// into the high bits the table's control bytes read.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct SlotHasher(u64);

impl SlotHasher {
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for SlotHasher {
    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.mix(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.mix(u64::from(v));
    }

    fn write_u16(&mut self, v: u16) {
        self.mix(u64::from(v));
    }

    fn write_u32(&mut self, v: u32) {
        self.mix(u64::from(v));
    }

    fn write_u64(&mut self, v: u64) {
        self.mix(v);
    }

    fn write_usize(&mut self, v: usize) {
        self.mix(v as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{BuildHasher, Hash};

    fn hash(key: impl Hash) -> u64 {
        BuildHasherDefault::<SlotHasher>::default().hash_one(key)
    }

    /// Neighbouring slots and generations hash apart, in the high bits too.
    #[test]
    fn neighbouring_slots_hash_apart() {
        let mut seen = std::collections::HashSet::new();
        let mut tops = std::collections::HashSet::new();
        for index in 0u32..1024 {
            for generation in 0u32..4 {
                let h = hash((index, generation));
                assert!(seen.insert(h));
                tops.insert(h >> 57);
            }
        }
        assert!(tops.len() > 100, "the control byte varies: {}", tops.len());
    }
}
