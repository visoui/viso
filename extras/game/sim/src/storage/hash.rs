//! The world hash: a Merkle combination, in fixed order, of per-page hashes
//! over canonical bytes, each cached in its page until the page is written.

use alloc::vec::Vec;

use super::layout::{FieldKind, Layout, canonical};
use super::page::Page;

const P0: u64 = 0xa076_1d64_78bd_642f;
const P1: u64 = 0xe703_7ed1_a0b4_28db;
const P2: u64 = 0x8ebc_6af0_9c88_c6e3;

fn mum(a: u64, b: u64) -> u64 {
    let r = u128::from(a) * u128::from(b);
    (r as u64) ^ ((r >> 64) as u64)
}

/// A fast 64-bit hash of little-endian words, the same on every platform.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Hasher(u64);

impl Hasher {
    pub(crate) fn new(seed: u64) -> Hasher {
        Hasher(mum(seed ^ P0, P1))
    }

    pub(crate) fn word(&mut self, w: u64) {
        self.0 = mum(self.0 ^ w ^ P2, P1 ^ w.rotate_left(29));
    }

    pub(crate) fn bytes(&mut self, bytes: &[u8]) {
        let word =
            |c: &[u8], i: usize| u64::from_le_bytes(c[i..i + 8].try_into().expect("8 bytes"));
        // Four independent lanes over 64-byte blocks, so the multiplies
        // overlap.
        let (blocks, rest) = bytes.as_chunks::<64>();
        if !blocks.is_empty() {
            let mut lanes = [self.0, self.0 ^ P0, self.0 ^ P1, self.0 ^ P2];
            for c in blocks {
                for (l, lane) in lanes.iter_mut().enumerate() {
                    *lane = mum(word(c, l * 16) ^ P0 ^ *lane, word(c, l * 16 + 8) ^ P1);
                }
            }
            self.0 = mum(lanes[0] ^ lanes[2], lanes[1] ^ lanes[3] ^ P2);
        }
        let (chunks, rest) = rest.as_chunks::<16>();
        for c in chunks {
            self.0 = mum(word(c, 0) ^ P0 ^ self.0, word(c, 8) ^ P1);
        }
        let mut tail = [0u8; 16];
        tail[..rest.len()].copy_from_slice(rest);
        self.0 = mum(
            word(&tail, 0) ^ P2 ^ self.0,
            word(&tail, 8) ^ (bytes.len() as u64),
        );
    }

    pub(crate) fn finish(self) -> u64 {
        mum(self.0 ^ P0, P2)
    }
}

/// Whether a record's raw bytes are its canonical bytes: no padding and no
/// float to fold, on a little-endian platform.
fn raw_is_canonical(layout: &Layout) -> bool {
    cfg!(target_endian = "little")
        && !layout.has_padding()
        && layout.fields.iter().all(|f| {
            !matches!(
                f.kind,
                FieldKind::F32
                    | FieldKind::F64
                    | FieldKind::Vec2
                    | FieldKind::Vec3
                    | FieldKind::Vec4
                    | FieldKind::Quat
            )
        })
}

/// For a layout of 4-byte lanes without padding, which lanes are floats.
fn float_lanes(layout: &Layout) -> Option<Vec<u32>> {
    if !cfg!(target_endian = "little") || layout.has_padding() {
        return None;
    }
    let mut mask = Vec::with_capacity(layout.size as usize / 4);
    for f in &layout.fields {
        let float = match f.kind {
            FieldKind::F32
            | FieldKind::Vec2
            | FieldKind::Vec3
            | FieldKind::Vec4
            | FieldKind::Quat => true,
            FieldKind::I32 | FieldKind::U32 | FieldKind::Entity | FieldKind::Asset => false,
            _ => return None,
        };
        mask.extend((0..f.kind.size() / 4).map(|_| if float { u32::MAX } else { 0 }));
    }
    Some(mask)
}

/// The hash of the first `rows` records of `layout` on `page`, cached in
/// it. `scratch` holds the canonical bytes while they are hashed.
pub(crate) fn page_hash(page: &Page, layout: &Layout, rows: usize, scratch: &mut Vec<u8>) -> u64 {
    if let Some(h) = page.cached_hash() {
        return h;
    }
    let size = layout.size as usize;
    let mut h = Hasher::new(rows as u64);
    if raw_is_canonical(layout) {
        // SAFETY: the first `rows` records are written and have no padding.
        h.bytes(unsafe { core::slice::from_raw_parts(page.ptr(), rows * size) });
    } else if let Some(mask) = float_lanes(layout) {
        // SAFETY: the first `rows` records are written 4-byte lanes, aligned.
        let words =
            unsafe { core::slice::from_raw_parts(page.ptr().cast::<u32>(), rows * size / 4) };
        scratch.clear();
        scratch.reserve(rows * size);
        for record in words.chunks_exact(mask.len()) {
            for (&w, &float) in record.iter().zip(&mask) {
                let nan = 0u32.wrapping_sub(u32::from((w & 0x7fff_ffff) > 0x7f80_0000)) & float;
                scratch.extend_from_slice(&((w & !nan) | (0x7fc0_0000 & nan)).to_le_bytes());
            }
        }
        h.bytes(scratch);
    } else {
        scratch.clear();
        for r in 0..rows {
            // SAFETY: record `r` is written.
            unsafe { canonical(layout, page.ptr().add(r * size), scratch) };
        }
        h.bytes(scratch);
    }
    page.cache_hash(h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lane_path_hashes_as_the_canonical_bytes() {
        let layout = Layout::new("v", &[("a", FieldKind::Vec3), ("n", FieldKind::U32)]);
        let words: [u32; 8] = [0xffc0_0001, 0x8000_0000, 3, 0x7fc0_0005, 1, 2, 3, 4];
        let mut page = Page::new(32, crate::storage::Stamp(0));
        // SAFETY: two records of 16 bytes fit the page.
        unsafe { core::ptr::copy_nonoverlapping(words.as_ptr().cast(), page.ptr_mut(), 32) };
        let lanes = page_hash(&page, &layout, 2, &mut Vec::new());
        let mut scratch = Vec::new();
        for r in 0..2 {
            // SAFETY: record `r` is written.
            unsafe { canonical(&layout, page.ptr().add(r * 16), &mut scratch) };
        }
        let mut h = Hasher::new(2);
        h.bytes(&scratch);
        assert_eq!(lanes, h.finish());
        // The integer lane that looks like a NaN is not folded.
        assert_eq!(&scratch[12..16], &0x7fc0_0005u32.to_le_bytes());
        assert_eq!(&scratch[0..4], &0x7fc0_0000u32.to_le_bytes());
    }

    #[test]
    fn the_hash_sees_every_byte_and_the_length() {
        let hash = |b: &[u8]| {
            let mut h = Hasher::new(0);
            h.bytes(b);
            h.finish()
        };
        let a = [1u8; 40];
        let mut b = a;
        b[39] = 2;
        assert_ne!(hash(&a), hash(&b));
        assert_ne!(hash(&a[..39]), hash(&a[..40]));
        let long: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        let mut other = long.clone();
        other[130] ^= 1;
        assert_ne!(hash(&long), hash(&other));
        other.swap(0, 16);
        assert_ne!(hash(&long), hash(&other));
        assert_ne!(hash(&[]), hash(&[0]));
        assert_eq!(hash(&a), hash(&[1u8; 40]));
    }
}
