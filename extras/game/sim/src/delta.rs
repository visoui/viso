//! Binary deltas: an encoding written as the runs it shares with an
//! earlier one and the bytes it does not. The server sends each client its
//! state as a delta against the last state the client acknowledged, so a
//! world that changed a little costs a little, wherever the change moved
//! the rest of the encoding to.
//!
//! The earlier encoding is cut into blocks; the new one is scanned with a
//! rolling hash of a block's width, and a window whose hash and bytes match
//! a block starts a copy, grown forward past the block as far as the bytes
//! agree. What lies between copies is sent as it is.
//!
//! Two encodings cut into [`Segment`]s, a store's pages and the bytes about
//! them, are diffed segment by segment instead ([`diff_segments`]): a page
//! as it was is one copy, a page changed is copied where its bytes agree
//! with the same page before, and nothing is hashed, so a delta costs the
//! pages, not the bytes.

use alloc::vec::Vec;

use crate::storage::Segment;

use viso_ende::{DecodeError, Decoder, Encoder};

use viso_behavior::codec::malformed;

/// The width of a block of the earlier encoding, in bytes.
const BLOCK: usize = 32;
/// The rolling hash's base.
const BASE: u32 = 0x0100_0193;

/// The hash of `window`, a block wide.
fn hash(window: &[u8]) -> u32 {
    window.iter().fold(0u32, |h, &b| {
        h.wrapping_mul(BASE).wrapping_add(u32::from(b) + 1)
    })
}

/// `BASE` to the power of a block's width less one: what the byte leaving
/// the window weighs.
fn top() -> u32 {
    (1..BLOCK).fold(1u32, |p, _| p.wrapping_mul(BASE))
}

/// An earlier encoding's blocks by hash: what [`diff_with`] looks a window
/// up in. Made once, it serves every delta against the same encoding.
pub struct Blocks(Vec<(u32, u32)>);

impl Blocks {
    pub fn of(base: &[u8]) -> Blocks {
        let mut blocks: Vec<(u32, u32)> = (0..base.len() / BLOCK)
            .map(|k| (hash(&base[k * BLOCK..(k + 1) * BLOCK]), (k * BLOCK) as u32))
            .collect();
        blocks.sort_unstable();
        Blocks(blocks)
    }
}

/// Writes `new` as a delta against `base` after whatever `out` holds.
pub fn diff(base: &[u8], new: &[u8], out: &mut Encoder) {
    diff_with(base, &Blocks::of(base), new, out);
}

/// [`diff`] against `base`, whose blocks are `blocks`.
pub fn diff_with(base: &[u8], blocks: &Blocks, new: &[u8], out: &mut Encoder) {
    out.write_varint(new.len() as u64);
    let mut runs = Runs {
        out,
        new,
        pending: 0,
        copy: None,
    };
    scan(&mut runs, base, 0, blocks, 0..new.len());
    runs.literal_to(new.len());
    runs.flush_copy();
}

/// Copies into `runs` the stretches of its new bytes `within` that agree
/// with `base` (which starts `offset` into the encoding copies read),
/// found by its `blocks`; the rest is left to be sent as it is.
fn scan(
    runs: &mut Runs<'_>,
    base: &[u8],
    offset: usize,
    blocks: &Blocks,
    within: core::ops::Range<usize>,
) {
    let new = &runs.new[..within.end];
    let blocks = &blocks.0;
    let mut at = within.start;
    let weight = top();
    let mut h = new.get(at..at + BLOCK).map_or(0, hash);
    while at + BLOCK <= new.len() {
        let window = &new[at..at + BLOCK];
        let first = blocks.partition_point(|&(k, _)| k < h);
        let found = blocks[first..]
            .iter()
            .take_while(|&&(k, _)| k == h)
            .map(|&(_, o)| o as usize)
            .find(|&o| &base[o..o + BLOCK] == window);
        if let Some(from) = found {
            let mut len = BLOCK;
            while at + len < new.len()
                && from + len < base.len()
                && new[at + len] == base[from + len]
            {
                len += 1;
            }
            runs.copy(at, offset + from, len);
            at += len;
            h = new.get(at..at + BLOCK).map_or(0, hash);
            continue;
        }
        if at + BLOCK < new.len() {
            h = h
                .wrapping_sub((u32::from(new[at]) + 1).wrapping_mul(weight))
                .wrapping_mul(BASE)
                .wrapping_add(u32::from(new[at + BLOCK]) + 1);
        }
        at += 1;
    }
}

/// The shortest run of agreeing bytes inside a changed segment sent as a
/// copy: longer than the copy's own few bytes.
const RUN: usize = 8;
/// How many bytes a changed segment is compared by at once.
const WIDE: usize = 32;

/// The runs a delta is written as, a copy following on from the last one
/// joined to it.
struct Runs<'a> {
    out: &'a mut Encoder,
    new: &'a [u8],
    /// Where the bytes not yet written start.
    pending: usize,
    /// The copy not yet written: where it reads and how long.
    copy: Option<(usize, usize)>,
}

impl Runs<'_> {
    fn flush_copy(&mut self) {
        if let Some((from, len)) = self.copy.take() {
            self.out.write_varint(((len as u64) << 1) | 1);
            self.out.write_varint(from as u64);
        }
    }

    /// The new bytes up to `at` are sent as they are.
    fn literal_to(&mut self, at: usize) {
        if at > self.pending {
            self.flush_copy();
            self.out.write_varint(((at - self.pending) as u64) << 1);
            self.out.write_raw(&self.new[self.pending..at]);
            self.pending = at;
        }
    }

    /// The `len` new bytes at `at` are the base's at `from`.
    fn copy(&mut self, at: usize, from: usize, len: usize) {
        if len == 0 {
            return;
        }
        self.literal_to(at);
        match &mut self.copy {
            Some((f, l)) if *f + *l == from => *l += len,
            _ => {
                self.flush_copy();
                self.copy = Some((from, len));
            }
        }
        self.pending = at + len;
    }
}

/// Writes `new`, cut into `new_segments`, as a delta against `base`, cut
/// into `base_segments`, after whatever `out` holds: each segment against
/// the base's of its key, a copy where they agree, the rest as it is.
pub fn diff_segments(
    base: &[u8],
    base_segments: &[Segment],
    new: &[u8],
    new_segments: &[Segment],
    out: &mut Encoder,
) {
    out.write_varint(new.len() as u64);
    // The base's segments are looked for where the last one found left
    // off, as they mostly come in the same order; by key, sorted once
    // when first needed, where not.
    let mut next = 0;
    let mut by_key: Option<Vec<(u64, u32)>> = None;
    let mut runs = Runs {
        out,
        new,
        pending: 0,
        copy: None,
    };
    for s in new_segments {
        let (at, len) = (s.at as usize, s.len as usize);
        let found = match base_segments.get(next) {
            Some(b) if b.key == s.key => Some(next),
            _ => {
                let sorted = by_key.get_or_insert_with(|| {
                    let mut keys: Vec<(u64, u32)> = base_segments
                        .iter()
                        .enumerate()
                        .map(|(i, b)| (b.key, i as u32))
                        .collect();
                    // Of the segments sharing a key, the last is found.
                    keys.sort_by_key(|&(k, _)| k);
                    keys
                });
                let end = sorted.partition_point(|&(k, _)| k <= s.key);
                (end > 0 && sorted[end - 1].0 == s.key).then(|| sorted[end - 1].1 as usize)
            }
        };
        let Some(i) = found else {
            continue;
        };
        next = i + 1;
        let b = &base_segments[i];
        let (from, was) = (b.at as usize, b.len as usize);
        let (Some(now), Some(then)) = (new.get(at..at + len), base.get(from..from + was)) else {
            continue;
        };
        if now == then {
            runs.copy(at, from, len);
            continue;
        }
        if len != was {
            // Grown or shrunk: what moved inside it found by its blocks.
            scan(&mut runs, then, from, &Blocks::of(then), at..at + len);
            continue;
        }
        // Changed in place: the stretches agreeing copied, the rest sent.
        let common = len.min(was);
        let mut i = 0;
        while i < common {
            // What agrees, a word block at a time, then byte by byte.
            let start = i;
            while i + WIDE <= common && now[i..i + WIDE] == then[i..i + WIDE] {
                i += WIDE;
            }
            while i < common && now[i] == then[i] {
                i += 1;
            }
            if i - start >= RUN {
                runs.copy(at + start, from + start, i - start);
            }
            while i < common && now[i] != then[i] {
                i += 1;
            }
        }
    }
    runs.literal_to(new.len());
    runs.flush_copy();
}

/// The longest encoding a delta makes: past any state a session sends, so
/// a few bytes of copies cannot ask for more memory than that.
const MAX_LEN: usize = 1 << 28;

/// The encoding the delta `dec` reads, against `base`.
///
/// # Errors
///
/// A delta that copies past `base`, does not add up to the length it names,
/// or names one longer than 256 MiB.
pub fn patch(base: &[u8], dec: &mut Decoder<'_>) -> Result<Vec<u8>, DecodeError> {
    let len = usize::try_from(dec.read_varint()?)
        .ok()
        .filter(|&len| len <= MAX_LEN)
        .ok_or_else(|| malformed(dec))?;
    let mut out = Vec::with_capacity(len.min(1 << 26));
    while out.len() < len {
        let op = dec.read_varint()?;
        let n = usize::try_from(op >> 1).map_err(|_| malformed(dec))?;
        if n == 0 || out.len() + n > len {
            return Err(malformed(dec));
        }
        if op & 1 == 0 {
            out.extend_from_slice(dec.read_raw(n)?);
        } else {
            let from = usize::try_from(dec.read_varint()?).map_err(|_| malformed(dec))?;
            let run = from
                .checked_add(n)
                .and_then(|end| base.get(from..end))
                .ok_or_else(|| malformed(dec))?;
            out.extend_from_slice(run);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(base: &[u8], new: &[u8]) -> usize {
        let mut enc = Encoder::new();
        diff(base, new, &mut enc);
        let bytes = enc.into_bytes();
        let back = patch(base, &mut Decoder::new(&bytes)).expect("a delta");
        assert_eq!(back, new);
        bytes.len()
    }

    /// Bytes no run of which repeats.
    fn noise(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (s >> 56) as u8
            })
            .collect()
    }

    #[test]
    fn a_small_change_costs_little_wherever_it_moves_the_rest() {
        let base = noise(8192, 1);
        assert!(round(&base, &base) < 16, "the same, a copy");
        let mut changed = base.clone();
        changed[4000] ^= 0xff;
        assert!(round(&base, &changed) < 80);
        // Bytes put in near the start shift everything after them.
        let mut grown = base[..100].to_vec();
        grown.extend_from_slice(b"twelve bytes");
        grown.extend_from_slice(&base[100..]);
        assert!(round(&base, &grown) < 120, "{}", round(&base, &grown));
        let shrunk = [&base[..3000], &base[3500..]].concat();
        assert!(round(&base, &shrunk) < 80);
        // Nothing in common: about the bytes themselves.
        let other = noise(4096, 2);
        assert!(round(&base, &other) < 4096 + 16);
        assert!(round(&[], &other) < 4096 + 16);
        assert_eq!(round(&base, &[]), 1);
    }

    fn segment(key: u64, at: usize, len: usize) -> Segment {
        Segment {
            key,
            at: at as u32,
            len: len as u32,
        }
    }

    #[test]
    fn segments_diff_against_the_segments_of_their_key() {
        let base = noise(4000, 4);
        let cut = [
            segment(2, 0, 1000),
            segment(3, 1000, 2000),
            segment(4, 3000, 1000),
        ];
        let round = |new: &[u8], segments: &[Segment]| {
            let mut enc = Encoder::new();
            diff_segments(&base, &cut, new, segments, &mut enc);
            let bytes = enc.into_bytes();
            let back = patch(&base, &mut Decoder::new(&bytes)).expect("a delta");
            assert_eq!(back, new);
            bytes.len()
        };
        assert!(round(&base, &cut) < 16, "the same, one copy");
        // The middle page changed in a few places, the last page gone, a
        // new one after: copies of what agrees, the new page sent.
        let mut new = base[..3000].to_vec();
        new[1500] ^= 1;
        new[2200] ^= 1;
        new.extend_from_slice(&noise(500, 5));
        let segments = [
            segment(2, 0, 1000),
            segment(3, 1000, 2000),
            segment(9, 3000, 500),
        ];
        let n = round(&new, &segments);
        assert!(n > 500 && n < 560, "{n}");
        // Moved: a page found by its key wherever it now is.
        let moved = [&base[3000..], &base[..3000]].concat();
        let segments = [
            segment(4, 0, 1000),
            segment(2, 1000, 1000),
            segment(3, 2000, 2000),
        ];
        assert!(round(&moved, &segments) < 24);
    }

    #[test]
    fn a_bad_delta_is_refused() {
        let base = noise(100, 3);
        let mut enc = Encoder::new();
        enc.write_varint(10);
        enc.write_varint((10 << 1) | 1);
        enc.write_varint(95);
        let bytes = enc.into_bytes();
        assert!(
            patch(&base, &mut Decoder::new(&bytes)).is_err(),
            "past the base"
        );
        let mut enc = Encoder::new();
        enc.write_varint(10);
        enc.write_varint(4 << 1);
        enc.write_raw(&[1, 2, 3, 4]);
        let bytes = enc.into_bytes();
        assert!(patch(&base, &mut Decoder::new(&bytes)).is_err(), "short");
    }

    #[test]
    fn a_delta_longer_than_any_state_is_refused_before_it_is_made() {
        let base = noise(100, 4);
        // A terabyte of copies of the base, a few bytes each.
        let mut enc = Encoder::new();
        enc.write_varint(1 << 40);
        for _ in 0..4 {
            enc.write_varint((100 << 1) | 1);
            enc.write_varint(0);
        }
        let bytes = enc.into_bytes();
        assert!(patch(&base, &mut Decoder::new(&bytes)).is_err());
        let mut enc = Encoder::new();
        enc.write_varint(MAX_LEN as u64 + 1);
        let bytes = enc.into_bytes();
        assert!(patch(&base, &mut Decoder::new(&bytes)).is_err());
    }
}
