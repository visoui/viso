//! The world hash: a Merkle combination, in fixed order, of per-page hashes
//! over canonical bytes, each cached in its page until the page is written.

use alloc::vec::Vec;

#[cfg(test)]
use super::layout::FieldKind;
use super::layout::{HashPlan, Layout, canonical};
use super::page::{PageRef, PageVec};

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

/// Hashes of their own combined in order over four independent lanes, so
/// the multiplies of a long run overlap.
pub(crate) struct Lanes {
    lanes: [u64; 4],
    n: u64,
}

impl Lanes {
    pub(crate) fn new(seed: u64) -> Lanes {
        Lanes {
            lanes: [seed ^ P0, seed ^ P1, seed ^ P2, seed],
            n: 0,
        }
    }

    pub(crate) fn push(&mut self, h: u64) {
        let lane = &mut self.lanes[(self.n & 3) as usize];
        *lane = mum(*lane ^ h ^ P2, P1 ^ h.rotate_left(29));
        self.n += 1;
    }

    pub(crate) fn finish(self) -> u64 {
        let [a, b, c, d] = self.lanes;
        mum(mum(a ^ P0, c ^ P1) ^ b, d ^ P2 ^ self.n)
    }
}

/// The hash of the first `rows` records of `layout` on `page`, cached in
/// it. `scratch` holds the canonical bytes while they are hashed.
pub(crate) fn page_hash(
    page: &PageRef,
    layout: &Layout,
    rows: usize,
    scratch: &mut Vec<u8>,
) -> u64 {
    if let Some(h) = page.cached_hash() {
        return h;
    }
    // SAFETY: the page's first `rows` records are written.
    page.cache_hash(unsafe { records_hash(page.ptr(), layout, rows, scratch) })
}

/// The hash of the first `rows` 8-byte words on `page` (entity ids, row
/// stamps), cached in it.
pub(crate) fn words_hash(page: &PageRef, rows: usize) -> u64 {
    if let Some(h) = page.cached_hash() {
        return h;
    }
    let mut h = Hasher::new(rows as u64);
    // SAFETY: the first `rows` words are written: an id is two `u32`s, a
    // stamp a `u64`, both read as their little-endian word.
    let words = unsafe { core::slice::from_raw_parts(page.ptr().cast::<[u8; 8]>(), rows) };
    for w in words {
        h.word(u64::from_le_bytes(*w));
    }
    page.cache_hash(h.finish())
}

/// The hash of a column's pages, cached in its page table: each page's
/// hash, by `page` given the page and its rows; not their stamps.
pub(crate) fn column_hash(
    pages: &PageVec,
    rows: impl Fn(usize) -> usize,
    mut page: impl FnMut(&PageRef, usize) -> u64,
) -> u64 {
    if let Some(h) = pages.cached_hash() {
        return h;
    }
    let mut h = Hasher::new(pages.len() as u64);
    for (p, pg) in pages.iter().enumerate() {
        h.word(page(pg, rows(p)));
    }
    pages.cache_hash(h.finish())
}

/// The canonical bytes of the `rows` records of `layout` at `at`, appended
/// to `out`: as [`canonical`] gives each, a page at a time.
///
/// # Safety
///
/// `at` is 16-aligned and holds `rows` records whose fields are written.
pub(crate) unsafe fn canonical_rows(
    at: *const u8,
    layout: &Layout,
    rows: usize,
    out: &mut Vec<u8>,
) {
    let size = layout.size as usize;
    match &layout.plan {
        HashPlan::Raw => {
            // SAFETY: the records are written and have no padding.
            out.extend_from_slice(unsafe { core::slice::from_raw_parts(at, rows * size) });
        }
        HashPlan::Lanes(mask) => {
            // SAFETY: the records are written 4-byte lanes, aligned.
            let words = unsafe { core::slice::from_raw_parts(at.cast::<u32>(), rows * size / 4) };
            let from = out.len();
            out.resize(from + rows * size, 0);
            let (lanes, _) = out[from..].as_chunks_mut::<4>();
            let fold = |w: u32, float: u32| {
                let nan = 0u32.wrapping_sub(u32::from((w & 0x7fff_ffff) > 0x7f80_0000)) & float;
                ((w & !nan) | (0x7fc0_0000 & nan)).to_le_bytes()
            };
            if mask.iter().all(|&m| m == u32::MAX) {
                for (o, &w) in lanes.iter_mut().zip(words) {
                    *o = fold(w, u32::MAX);
                }
            } else {
                for (o, w) in lanes
                    .chunks_exact_mut(mask.len())
                    .zip(words.chunks_exact(mask.len()))
                {
                    for ((o, &w), &m) in o.iter_mut().zip(w).zip(mask.iter()) {
                        *o = fold(w, m);
                    }
                }
            }
        }
        HashPlan::Fields => {
            for r in 0..rows {
                // SAFETY: record `r` is written.
                unsafe { canonical(layout, at.add(r * size), out) };
            }
        }
    }
}

/// The hash of the `rows` records of `layout` at `at`.
///
/// # Safety
///
/// `at` is 16-aligned and holds `rows` records whose fields are written.
pub(crate) unsafe fn records_hash(
    at: *const u8,
    layout: &Layout,
    rows: usize,
    scratch: &mut Vec<u8>,
) -> u64 {
    let mut h = Hasher::new(rows as u64);
    match &layout.plan {
        HashPlan::Raw => {
            // SAFETY: the records are written and have no padding.
            h.bytes(unsafe { core::slice::from_raw_parts(at, rows * layout.size as usize) });
        }
        _ => {
            scratch.clear();
            // SAFETY: as the caller's.
            unsafe { canonical_rows(at, layout, rows, scratch) };
            h.bytes(scratch);
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lane_path_hashes_as_the_canonical_bytes() {
        let layout = Layout::new("v", &[("a", FieldKind::Vec3), ("n", FieldKind::U32)]);
        let words: [u32; 8] = [0xffc0_0001, 0x8000_0000, 3, 0x7fc0_0005, 1, 2, 3, 4];
        let mut page = PageRef::new(&Default::default(), 32, crate::storage::Stamp(0));
        // SAFETY: two records of 16 bytes fit the page.
        unsafe {
            core::ptr::copy_nonoverlapping(
                words.as_ptr().cast(),
                page.write(crate::storage::Stamp(0)).ptr_mut(),
                32,
            )
        };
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
