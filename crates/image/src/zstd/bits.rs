//! The two bit orders the format uses: table descriptions read forward from
//! the low bit of each byte, and entropy-coded streams read backward from
//! the stream's last byte, whose highest set bit marks where the data
//! starts.

use super::ZstdError;

/// A backward bitstream: bits come out from the last byte's top down to the
/// first byte's bit 0. Reading past the first byte yields zero bits and
/// leaves [`Backward::remaining`] negative, which the caller checks once
/// its decode is done.
pub(super) struct Backward<'a> {
    src: &'a [u8],
    /// Where the eight bytes loaded in `bits` start; once 0, nothing more
    /// is loaded and the container only shifts zeros in.
    index: usize,
    /// The stream's bytes at `index`, little-endian: the next bit to read
    /// is `consumed` bits down from the top.
    bits: u64,
    consumed: u32,
    /// Zero bits taken in past the start of the stream.
    phantom: u64,
}

impl<'a> Backward<'a> {
    /// A stream over `src`, positioned after its padding: the zero bits and
    /// the set bit at the top of its last byte.
    pub(super) fn new(src: &'a [u8]) -> Result<Self, ZstdError> {
        let last = *src.last().ok_or(ZstdError("empty bitstream"))?;
        if last == 0 {
            return Err(ZstdError("bitstream without its end mark"));
        }
        let consumed = last.leading_zeros() + 1;
        Ok(if src.len() >= 8 {
            let index = src.len() - 8;
            Self {
                src,
                index,
                bits: load(src, index),
                consumed,
                phantom: 0,
            }
        } else {
            // A short stream: the bytes at the top, zeros below them.
            let mut word = [0u8; 8];
            word[8 - src.len()..].copy_from_slice(src);
            Self {
                src,
                index: 0,
                bits: u64::from_le_bytes(word),
                consumed,
                phantom: 8 * (8 - src.len() as u64),
            }
        })
    }

    /// Makes at least 56 bits readable, zeros once the stream's bytes run
    /// out.
    #[inline(always)]
    pub(super) fn refill(&mut self) {
        if self.index >= 8 {
            self.index -= (self.consumed >> 3) as usize;
            self.consumed &= 7;
            self.bits = load(self.src, self.index);
        } else {
            self.refill_tail();
        }
    }

    /// The first bytes: loaded as far as the stream goes, then zeros
    /// shifted in. Inlined, so that a reader stays in registers.
    #[inline(always)]
    fn refill_tail(&mut self) {
        if self.index > 0 {
            let bytes = ((self.consumed >> 3) as usize).min(self.index);
            self.index -= bytes;
            self.consumed -= 8 * bytes as u32;
            self.bits = load(self.src, self.index);
            if self.index > 0 {
                return;
            }
        }
        self.bits = self.bits.checked_shl(self.consumed).unwrap_or(0);
        self.phantom += u64::from(self.consumed);
        self.consumed = 0;
    }

    /// The next `n` bits, `n` at most the bits readable (56 after a
    /// refill).
    #[inline(always)]
    pub(super) fn read(&mut self, n: u32) -> u32 {
        let value = ((self.bits << self.consumed) >> 1) >> (63 - n);
        self.consumed += n;
        value as u32
    }

    /// The next 11 bits, left in the stream.
    #[inline(always)]
    pub(super) fn peek11(&self) -> usize {
        ((self.bits << self.consumed) >> 53) as usize
    }

    /// Drops `n` bits, `n` at most the bits readable.
    #[inline(always)]
    pub(super) fn skip(&mut self, n: u32) {
        self.consumed += n;
    }

    /// The stream's bits not yet read; negative once reads went past its
    /// start.
    pub(super) fn remaining(&self) -> i64 {
        8 * self.index as i64 + 64 - i64::from(self.consumed) - self.phantom as i64
    }
}

/// The eight bytes of `src` at `index`, little-endian.
#[inline(always)]
fn load(src: &[u8], index: usize) -> u64 {
    u64::from_le_bytes(src[index..index + 8].try_into().expect("eight bytes"))
}

/// A forward bitstream over a table description, bits taken from each
/// byte's low end first. Reads past the end yield zeros; [`Forward::bytes`]
/// tells the caller how far it went.
pub(super) struct Forward<'a> {
    src: &'a [u8],
    bit: usize,
}

impl<'a> Forward<'a> {
    pub(super) fn new(src: &'a [u8]) -> Self {
        Self { src, bit: 0 }
    }

    /// The next 32 bits, left in the stream.
    pub(super) fn peek32(&self) -> u32 {
        let byte = self.bit >> 3;
        let mut word = 0u64;
        for i in 0..5 {
            let b = self.src.get(byte + i).copied().unwrap_or(0);
            word |= u64::from(b) << (8 * i);
        }
        (word >> (self.bit & 7)) as u32
    }

    pub(super) fn skip(&mut self, n: u32) {
        self.bit += n as usize;
    }

    /// The bytes the reads have touched, the last one partly.
    pub(super) fn bytes(&self) -> usize {
        self.bit.div_ceil(8)
    }
}
