//! A compressed block's literals: stored as they are, one byte repeated, or
//! Huffman-coded in one stream or four, with the code described in the
//! block or reused from the frame's previous one.

use super::ZstdError;
use super::bits::Backward;
use super::fse::{self, Cell, MAX_STATES};

/// The longest Huffman code the format allows, in bits.
const MAX_CODE: u32 = 11;

/// A Huffman decoding table looked up with the next 11 bits of a stream:
/// each entry holds a symbol in its low byte and its code length above.
pub(super) struct Huffman {
    table: Box<[u16; 1 << MAX_CODE]>,
    ready: bool,
}

impl Huffman {
    pub(super) fn new() -> Self {
        Self {
            table: Box::new([0; 1 << MAX_CODE]),
            ready: false,
        }
    }

    /// Forgets the table, as a new frame starts.
    pub(super) fn reset(&mut self) {
        self.ready = false;
    }

    /// Reads a code description at the start of `src` into the table and
    /// returns the bytes it takes.
    fn read(&mut self, src: &[u8]) -> Result<usize, ZstdError> {
        let header = *src.first().ok_or(ZstdError("literals truncated"))?;
        let mut weights = [0u8; 256];
        let (count, used) = if header < 128 {
            let size = usize::from(header);
            let body = src
                .get(1..1 + size)
                .ok_or(ZstdError("Huffman description truncated"))?;
            (fse_weights(body, &mut weights)?, 1 + size)
        } else {
            let count = usize::from(header) - 127;
            let size = count.div_ceil(2);
            let body = src
                .get(1..1 + size)
                .ok_or(ZstdError("Huffman description truncated"))?;
            for (i, w) in weights[..count].iter_mut().enumerate() {
                let byte = body[i / 2];
                *w = if i % 2 == 0 { byte >> 4 } else { byte & 15 };
            }
            (count, 1 + size)
        };
        self.build(&mut weights, count)?;
        Ok(used)
    }

    /// Builds the table from the weights of the first `count` symbols; the
    /// weight of the symbol after them is what completes the code.
    fn build(&mut self, weights: &mut [u8; 256], count: usize) -> Result<(), ZstdError> {
        let mut total = 0u32;
        for &w in &weights[..count] {
            if u32::from(w) > MAX_CODE {
                return Err(ZstdError("Huffman weight too large"));
            }
            if w > 0 {
                total += 1 << (w - 1);
            }
        }
        if total == 0 {
            return Err(ZstdError("Huffman code without symbols"));
        }
        let max_bits = 32 - total.leading_zeros();
        if max_bits > MAX_CODE {
            return Err(ZstdError("Huffman code too long"));
        }
        let rest = (1u32 << max_bits) - total;
        if !rest.is_power_of_two() {
            return Err(ZstdError("Huffman weights do not complete a code"));
        }
        weights[count] = (32 - rest.leading_zeros()) as u8;
        let symbols = count + 1;

        // Codes run from the lightest weight, the longest codes, up; within
        // a weight in symbol order. Each takes `2^(w-1)` entries at the
        // code's own length, scaled to the 11-bit lookup.
        let scale = MAX_CODE - max_bits;
        let mut start = [0u32; MAX_CODE as usize + 2];
        let mut per_weight = [0u32; MAX_CODE as usize + 2];
        for &w in &weights[..symbols] {
            per_weight[usize::from(w)] += 1;
        }
        let mut next = 0u32;
        for w in 1..=max_bits as usize {
            start[w] = next;
            next += per_weight[w] << (w - 1);
        }
        for (symbol, &w) in weights[..symbols].iter().enumerate() {
            if w == 0 {
                continue;
            }
            let w = usize::from(w);
            let length = max_bits + 1 - w as u32;
            let entry = (length << 8) as u16 | symbol as u16;
            let from = (start[w] << scale) as usize;
            let span = 1usize << (w - 1 + scale as usize);
            self.table[from..from + span].fill(entry);
            start[w] += 1 << (w - 1);
        }
        self.ready = true;
        Ok(())
    }
}

/// Huffman weights coded with a finite-state table, two states taking
/// turns; returns how many it decoded.
fn fse_weights(src: &[u8], weights: &mut [u8; 256]) -> Result<usize, ZstdError> {
    let mut counts = [0i16; 256];
    let (log, symbols, used) = fse::read_counts(src, 6, 255, &mut counts)?;
    let mut table = [Cell::default(); MAX_STATES];
    fse::build(&counts[..symbols], log, &mut table)?;
    let mut bits = Backward::new(&src[used..])?;
    let mut states = [bits.read(log) as usize, bits.read(log) as usize];
    let mut n = 0usize;
    let mut turn = 0;
    loop {
        if n >= 255 {
            return Err(ZstdError("too many Huffman weights"));
        }
        let cell = table[states[turn]];
        weights[n] = cell.symbol;
        n += 1;
        bits.refill();
        states[turn] = usize::from(cell.base) + bits.read(u32::from(cell.bits)) as usize;
        if bits.remaining() < 0 {
            if n >= 255 {
                return Err(ZstdError("too many Huffman weights"));
            }
            weights[n] = table[states[1 - turn]].symbol;
            return Ok(n + 1);
        }
        turn = 1 - turn;
    }
}

/// Decodes the literals section at the start of `block` into `out`, which
/// holds `cap` bytes plus 32 of slack; returns the literal count and the
/// section's size in bytes.
pub(super) fn read(
    block: &[u8],
    huffman: &mut Huffman,
    out: &mut [u8],
    cap: usize,
) -> Result<(usize, usize), ZstdError> {
    let b0 = *block.first().ok_or(ZstdError("literals truncated"))?;
    let kind = b0 & 3;
    let format = (b0 >> 2) & 3;
    let byte = |i: usize| -> Result<u32, ZstdError> {
        block
            .get(i)
            .map(|&b| u32::from(b))
            .ok_or(ZstdError("literals header truncated"))
    };
    if kind < 2 {
        let (size, header) = match format {
            0 | 2 => (usize::from(b0 >> 3), 1),
            1 => ((u32::from(b0 >> 4) + (byte(1)? << 4)) as usize, 2),
            _ => (
                (u32::from(b0 >> 4) + (byte(1)? << 4) + (byte(2)? << 12)) as usize,
                3,
            ),
        };
        if size > cap {
            return Err(ZstdError("literals larger than the block"));
        }
        if kind == 0 {
            let body = block
                .get(header..header + size)
                .ok_or(ZstdError("literals truncated"))?;
            out[..size].copy_from_slice(body);
            return Ok((size, header + size));
        }
        let value = *block.get(header).ok_or(ZstdError("literals truncated"))?;
        out[..size].fill(value);
        return Ok((size, header + 1));
    }

    let (size, compressed, header, streams) = match format {
        0 | 1 => {
            let v = u32::from(b0) | byte(1)? << 8 | byte(2)? << 16;
            (
                (v >> 4) & 0x3ff,
                v >> 14,
                3,
                if format == 0 { 1 } else { 4 },
            )
        }
        2 => {
            let v = u32::from(b0) | byte(1)? << 8 | byte(2)? << 16 | byte(3)? << 24;
            ((v >> 4) & 0x3fff, v >> 18, 4, 4)
        }
        _ => {
            let v = u32::from(b0) | byte(1)? << 8 | byte(2)? << 16 | byte(3)? << 24;
            ((v >> 4) & 0x3_ffff, (v >> 22) | byte(4)? << 10, 5, 4)
        }
    };
    let (size, compressed) = (size as usize, compressed as usize);
    if size > cap {
        return Err(ZstdError("literals larger than the block"));
    }
    let mut body = block
        .get(header..header + compressed)
        .ok_or(ZstdError("literals truncated"))?;
    if kind == 2 {
        let used = huffman.read(body)?;
        body = &body[used..];
    } else if !huffman.ready {
        return Err(ZstdError("literals reuse a Huffman code never given"));
    }
    let out = &mut out[..size];
    if streams == 1 {
        decode_stream(&huffman.table, body, out)?;
    } else {
        decode_four(&huffman.table, body, out)?;
    }
    Ok((size, header + compressed))
}

#[inline(always)]
fn symbol(table: &[u16; 1 << MAX_CODE], bits: &mut Backward<'_>) -> u8 {
    let entry = table[bits.peek11()];
    bits.skip(u32::from(entry >> 8));
    entry as u8
}

/// Ends a stream: its bits must be used exactly.
fn finish(bits: &Backward<'_>) -> Result<(), ZstdError> {
    if bits.remaining() != 0 {
        return Err(ZstdError("Huffman stream does not end with its literals"));
    }
    Ok(())
}

/// One Huffman stream decoded into all of `out`.
fn decode_stream(
    table: &[u16; 1 << MAX_CODE],
    src: &[u8],
    out: &mut [u8],
) -> Result<(), ZstdError> {
    let mut bits = Backward::new(src)?;
    let (chunks, rest) = out.as_chunks_mut::<5>();
    for chunk in chunks {
        bits.refill();
        for b in chunk {
            *b = symbol(table, &mut bits);
        }
    }
    for b in rest {
        bits.refill();
        *b = symbol(table, &mut bits);
    }
    finish(&bits)
}

/// Four Huffman streams, after a table of the first three's sizes, decoded
/// into the four quarters of `out`, the last one shorter when the size
/// does not divide.
fn decode_four(table: &[u16; 1 << MAX_CODE], src: &[u8], out: &mut [u8]) -> Result<(), ZstdError> {
    if src.len() < 6 {
        return Err(ZstdError("Huffman streams truncated"));
    }
    let size = |i: usize| usize::from(u16::from_le_bytes([src[i], src[i + 1]]));
    let (s0, s1, s2) = (size(0), size(2), size(4));
    let data = &src[6..];
    if s0 + s1 + s2 > data.len() {
        return Err(ZstdError("Huffman streams truncated"));
    }
    let (d0, data) = data.split_at(s0);
    let (d1, data) = data.split_at(s1);
    let (d2, d3) = data.split_at(s2);
    let quarter = out.len().div_ceil(4);
    if 3 * quarter > out.len() {
        return Err(ZstdError("too few literals for four streams"));
    }
    let (o0, rest) = out.split_at_mut(quarter);
    let (o1, rest) = rest.split_at_mut(quarter);
    let (o2, o3) = rest.split_at_mut(quarter);
    let mut readers = [
        Backward::new(d0)?,
        Backward::new(d1)?,
        Backward::new(d2)?,
        Backward::new(d3)?,
    ];
    // The last quarter is the shortest: all four run together through its
    // length, four symbols each per refill, then each finishes alone.
    let together = o3.len() / 4 * 4;
    let [r0, r1, r2, r3] = &mut readers;
    for (((c0, c1), c2), c3) in o0[..together]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(o1[..together].as_chunks_mut::<4>().0)
        .zip(o2[..together].as_chunks_mut::<4>().0)
        .zip(o3[..together].as_chunks_mut::<4>().0)
    {
        r0.refill();
        r1.refill();
        r2.refill();
        r3.refill();
        for k in 0..4 {
            c0[k] = symbol(table, r0);
            c1[k] = symbol(table, r1);
            c2[k] = symbol(table, r2);
            c3[k] = symbol(table, r3);
        }
    }
    for (o, r) in [o0, o1, o2, o3].into_iter().zip(readers.iter_mut()) {
        let (chunks, rest) = o[together..].as_chunks_mut::<4>();
        for chunk in chunks {
            r.refill();
            for b in chunk {
                *b = symbol(table, r);
            }
        }
        for b in rest {
            r.refill();
            *b = symbol(table, r);
        }
        finish(r)?;
    }
    Ok(())
}
