//! Geometry the renderer cuts from a primitive's look (a mesh gradient's
//! triangles, a border's strip), kept by what it was cut from, so a
//! primitive that stays or only moves is cut once.

use std::collections::HashMap;

/// What a cut is cut from: hashed to find it, compared to be sure.
pub(crate) trait CutKey {
    /// A hash of the key.
    fn hash(&self) -> u64;
    /// Whether it is the same as `other`.
    fn matches(&self, other: &Self) -> bool;
}

/// A cut's size, to bound what the cache keeps.
pub(crate) trait CutBytes {
    /// The bytes it holds.
    fn bytes(&self) -> usize;
}

/// A multiply-rotate fold of 32-bit words.
#[derive(Default)]
pub(crate) struct Fold(pub(crate) u64);

impl Fold {
    /// Fold `v` in.
    pub(crate) fn add(&mut self, v: u32) {
        self.0 = (self.0 ^ u64::from(v))
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .rotate_left(29);
    }

    /// Fold in the bits of each of `values`.
    pub(crate) fn floats(&mut self, values: &[f32]) {
        for v in values {
            self.add(v.to_bits());
        }
    }
}

/// A cut the cache holds, and the upload that last used it.
#[derive(Debug)]
struct Kept<K, V> {
    key: K,
    cut: V,
    used: u64,
}

/// How many uploads a cut no upload used is kept for.
pub(crate) const KEEP_UPLOADS: u64 = 120;

/// The bytes of cuts kept past those the last upload used: an animated
/// primitive makes a new cut each frame, and its old ones go.
pub(crate) const KEEP_BYTES: usize = 8 << 20;

/// Cuts by what they are cut from.
#[derive(Debug)]
pub(crate) struct Cuts<K, V> {
    cuts: HashMap<u64, Kept<K, V>>,
    /// The bytes the cuts hold.
    bytes: usize,
    upload: u64,
    made: u64,
}

impl<K, V> Default for Cuts<K, V> {
    fn default() -> Self {
        Cuts {
            cuts: HashMap::new(),
            bytes: 0,
            upload: 0,
            made: 0,
        }
    }
}

impl<K: CutKey, V: CutBytes + Clone> Cuts<K, V> {
    /// Start an upload: cuts the last [`KEEP_UPLOADS`] uploads did not use go.
    /// Past [`KEEP_BYTES`], only the cuts the last upload used stay.
    pub(crate) fn begin_upload(&mut self) {
        self.upload += 1;
        let over = self.bytes > KEEP_BYTES;
        if over || self.cuts.len() > 8 {
            let upload = self.upload;
            let keep = if over { 1 } else { KEEP_UPLOADS };
            let bytes = &mut self.bytes;
            self.cuts.retain(|_, kept| {
                let stays = upload.saturating_sub(kept.used) <= keep;
                if !stays {
                    *bytes -= kept.cut.bytes();
                }
                stays
            });
        }
    }

    /// The cut of `key`, kept or made now by `cut`.
    pub(crate) fn get(&mut self, key: K, cut: impl FnOnce() -> V) -> V {
        let hash = key.hash();
        let upload = self.upload;
        if let Some(kept) = self.cuts.get_mut(&hash)
            && kept.key.matches(&key)
        {
            kept.used = upload;
            return kept.cut.clone();
        }
        let made = cut();
        self.made += 1;
        self.bytes += made.bytes();
        let kept = Kept {
            key,
            cut: made.clone(),
            used: upload,
        };
        if let Some(old) = self.cuts.insert(hash, kept) {
            self.bytes -= old.cut.bytes();
        }
        made
    }

    /// How many cuts it has made.
    #[cfg(test)]
    pub(crate) fn made(&self) -> u64 {
        self.made
    }

    /// The bytes the cuts hold.
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}
