//! Zstandard decompression, for the texture levels a KTX2 file stores
//! supercompressed.
//!
//! [`decompress`] decodes every frame of its input in turn, skipping
//! skippable frames, into one buffer of exactly the size the caller
//! expects; it never allocates by what a frame header claims. Frames that
//! need a dictionary are refused. A frame's checksum, when it has one, is
//! verified. Frames are independent: a match reaches back only into its
//! own frame's output.
//!
//! Input is untrusted: every size and offset is checked against the
//! format's limits and the output's size, and broken input is an error,
//! never a panic.

// Called by the KTX2 reader.
#![cfg_attr(not(test), allow(dead_code))]

mod bits;
mod fse;
mod literals;
mod sequences;
#[cfg(test)]
mod tests;

use std::fmt;

use literals::Huffman;
use sequences::Sequences;

/// Why an input does not decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ZstdError(&'static str);

impl fmt::Display for ZstdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for ZstdError {}

const FRAME_MAGIC: u32 = 0xfd2f_b528;
/// The largest block, decoded or not.
const MAX_BLOCK: usize = 128 << 10;

/// The frames of `src` decoded, which must come to exactly `len` bytes.
pub(crate) fn decompress(src: &[u8], len: usize) -> Result<Vec<u8>, ZstdError> {
    // A block that makes output takes at least four bytes of input and
    // makes at most its largest size: a longer output cannot come from
    // this input.
    if len > src.len().saturating_mul(MAX_BLOCK / 4) {
        return Err(ZstdError("output larger than the input can make"));
    }
    let mut out = vec![0u8; len];
    let mut decoder = Decoder {
        huffman: Huffman::new(),
        sequences: Sequences::new(),
        lits: vec![0u8; len.min(MAX_BLOCK) + 32],
        pos: 0,
    };
    let mut rest = src;
    let mut frames = 0usize;
    while !rest.is_empty() {
        let magic = u32::from_le_bytes(
            rest.get(..4)
                .ok_or(ZstdError("bytes after the last frame"))?
                .try_into()
                .expect("four bytes"),
        );
        if magic & 0xffff_fff0 == 0x184d_2a50 {
            let size = rest
                .get(4..8)
                .ok_or(ZstdError("skippable frame truncated"))?;
            let size = u32::from_le_bytes(size.try_into().expect("four bytes")) as usize;
            rest = rest
                .get(8..)
                .and_then(|r| r.get(size..))
                .ok_or(ZstdError("skippable frame truncated"))?;
            continue;
        }
        if magic != FRAME_MAGIC {
            return Err(ZstdError("not a Zstandard frame"));
        }
        rest = decoder.frame(&rest[4..], &mut out)?;
        frames += 1;
    }
    if frames == 0 {
        return Err(ZstdError("no Zstandard frame"));
    }
    if decoder.pos != len {
        return Err(ZstdError("output smaller than expected"));
    }
    Ok(out)
}

/// The state blocks carry from one to the next: the Huffman code and
/// sequence tables a block may reuse, the literals buffer, and where the
/// output has reached.
struct Decoder {
    huffman: Huffman,
    sequences: Sequences,
    /// A block's literals, with 32 bytes of slack past the largest count.
    lits: Vec<u8>,
    pos: usize,
}

impl Decoder {
    /// Decodes the frame `src` starts with, after its magic number, into
    /// `out`; returns the input after it.
    fn frame<'a>(&mut self, src: &'a [u8], out: &mut [u8]) -> Result<&'a [u8], ZstdError> {
        let truncated = ZstdError("frame header truncated");
        let descriptor = *src.first().ok_or(truncated)?;
        let size_flag = descriptor >> 6;
        let single = descriptor & 0x20 != 0;
        let checksum = descriptor & 0x04 != 0;
        let dictionary_bytes = [0, 1, 2, 4][usize::from(descriptor & 3)];
        if descriptor & 0x08 != 0 {
            return Err(ZstdError("reserved frame header bit set"));
        }
        let mut at = 1;
        let mut window = 0u64;
        if !single {
            let w = *src.get(at).ok_or(truncated)?;
            at += 1;
            let log = 10 + u32::from(w >> 3);
            let base = 1u64 << log;
            window = base + (base >> 3) * u64::from(w & 7);
        }
        let mut field = |n: usize| -> Result<u64, ZstdError> {
            let bytes = src.get(at..at + n).ok_or(truncated)?;
            at += n;
            Ok(bytes.iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b)))
        };
        if field(dictionary_bytes)? != 0 {
            return Err(ZstdError("frame needs a dictionary"));
        }
        let content = match (size_flag, single) {
            (0, false) => None,
            (0, true) => Some(field(1)?),
            (1, _) => Some(field(2)? + 256),
            (2, _) => Some(field(4)?),
            _ => Some(field(8)?),
        };
        let start = self.pos;
        if let Some(content) = content {
            if content > (out.len() - start) as u64 {
                return Err(ZstdError("frame larger than the expected output"));
            }
            if single {
                window = content;
            }
        }
        let max_block = window.min(MAX_BLOCK as u64) as usize;

        self.huffman.reset();
        self.sequences.reset();
        let mut rest = &src[at..];
        loop {
            let header = rest.get(..3).ok_or(ZstdError("block header truncated"))?;
            let header =
                u32::from(header[0]) | u32::from(header[1]) << 8 | u32::from(header[2]) << 16;
            rest = &rest[3..];
            let last = header & 1 != 0;
            let size = (header >> 3) as usize;
            let block_start = self.pos;
            match (header >> 1) & 3 {
                0 => {
                    if size > max_block {
                        return Err(ZstdError("block larger than allowed"));
                    }
                    let body = rest.get(..size).ok_or(ZstdError("block truncated"))?;
                    if size > out.len() - self.pos {
                        return Err(ZstdError("output larger than expected"));
                    }
                    out[self.pos..self.pos + size].copy_from_slice(body);
                    self.pos += size;
                    rest = &rest[size..];
                }
                1 => {
                    if size > max_block {
                        return Err(ZstdError("block larger than allowed"));
                    }
                    let byte = *rest.first().ok_or(ZstdError("block truncated"))?;
                    if size > out.len() - self.pos {
                        return Err(ZstdError("output larger than expected"));
                    }
                    out[self.pos..self.pos + size].fill(byte);
                    self.pos += size;
                    rest = &rest[1..];
                }
                2 => {
                    if size > max_block {
                        return Err(ZstdError("block larger than allowed"));
                    }
                    let body = rest.get(..size).ok_or(ZstdError("block truncated"))?;
                    self.compressed(body, out, start)?;
                    if self.pos - block_start > max_block {
                        return Err(ZstdError("block larger than allowed"));
                    }
                    rest = &rest[size..];
                }
                _ => return Err(ZstdError("reserved block type")),
            }
            if last {
                break;
            }
        }
        let made = &out[start..self.pos];
        if let Some(content) = content
            && made.len() as u64 != content
        {
            return Err(ZstdError("frame size differs from its header"));
        }
        if checksum {
            let stored = rest.get(..4).ok_or(ZstdError("frame checksum truncated"))?;
            if xxh64(made) as u32 != u32::from_le_bytes(stored.try_into().expect("four bytes")) {
                return Err(ZstdError("frame checksum mismatch"));
            }
            rest = &rest[4..];
        }
        Ok(rest)
    }

    /// Decodes a compressed block: its literals, then its sequences.
    fn compressed(&mut self, block: &[u8], out: &mut [u8], frame: usize) -> Result<(), ZstdError> {
        let cap = (self.lits.len() - 32).min(out.len() - self.pos);
        let (count, used) = literals::read(block, &mut self.huffman, &mut self.lits, cap)?;
        self.sequences
            .run(&block[used..], &self.lits, count, out, &mut self.pos, frame)
    }
}

/// The 64-bit xxHash of `data` with seed 0.
fn xxh64(data: &[u8]) -> u64 {
    const P1: u64 = 0x9e37_79b1_85eb_ca87;
    const P2: u64 = 0xc2b2_ae3d_27d4_eb4f;
    const P3: u64 = 0x1656_67b1_9e37_79f9;
    const P4: u64 = 0x85eb_ca77_c2b2_ae63;
    const P5: u64 = 0x27d4_eb2f_1656_67c5;
    let round = |acc: u64, input: u64| {
        acc.wrapping_add(input.wrapping_mul(P2))
            .rotate_left(31)
            .wrapping_mul(P1)
    };
    let merge = |acc: u64, v: u64| (acc ^ round(0, v)).wrapping_mul(P1).wrapping_add(P4);
    let word = |b: &[u8]| u64::from_le_bytes(b[..8].try_into().expect("eight bytes"));

    let (stripes, mut tail) = data.as_chunks::<32>();
    let mut h = if stripes.is_empty() {
        P5
    } else {
        let mut v = [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)];
        for stripe in stripes {
            for (i, lane) in v.iter_mut().enumerate() {
                *lane = round(*lane, word(&stripe[8 * i..]));
            }
        }
        let mut h = v[0]
            .rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18));
        for lane in v {
            h = merge(h, lane);
        }
        h
    };
    h = h.wrapping_add(data.len() as u64);
    while tail.len() >= 8 {
        h ^= round(0, word(tail));
        h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
        tail = &tail[8..];
    }
    if tail.len() >= 4 {
        let v = u32::from_le_bytes(tail[..4].try_into().expect("four bytes"));
        h ^= u64::from(v).wrapping_mul(P1);
        h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
        tail = &tail[4..];
    }
    for &b in tail {
        h ^= u64::from(b).wrapping_mul(P5);
        h = h.rotate_left(11).wrapping_mul(P1);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^= h >> 32;
    h
}
