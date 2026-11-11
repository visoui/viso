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

use alloc::vec::Vec;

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
    let blocks = &blocks.0;
    let literal = |out: &mut Encoder, bytes: &[u8]| {
        if !bytes.is_empty() {
            out.write_varint((bytes.len() as u64) << 1);
            out.write_raw(bytes);
        }
    };
    let (mut at, mut pending) = (0usize, 0usize);
    let weight = top();
    let mut h = new.get(..BLOCK).map_or(0, hash);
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
            literal(out, &new[pending..at]);
            out.write_varint(((len as u64) << 1) | 1);
            out.write_varint(from as u64);
            at += len;
            pending = at;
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
    literal(out, &new[pending..]);
}

/// The encoding the delta `dec` reads, against `base`.
///
/// # Errors
///
/// A delta that copies past `base` or does not add up to the length it
/// names.
pub fn patch(base: &[u8], dec: &mut Decoder<'_>) -> Result<Vec<u8>, DecodeError> {
    let len = usize::try_from(dec.read_varint()?).map_err(|_| malformed(dec))?;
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
}
