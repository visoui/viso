//! The canonical Huffman code PIZ and DWA compress 16-bit words with: a
//! header, the code lengths of the symbols in use — themselves packed in
//! six bits each with runs of zeros — then the code bits. A pseudo-symbol
//! one past the largest repeats the word before it as many more times as
//! the eight bits after it say.

use super::bad;
use crate::raster::AssetError;

/// Symbols: every 16-bit word and the run pseudo-symbol.
const SYMBOLS: usize = (1 << 16) + 1;
/// The longest code.
const MAX_LENGTH: usize = 58;
/// Bits a code's first lookup resolves; longer codes are searched.
const TABLE_BITS: u32 = 14;
/// A table entry whose bits begin a longer code.
const LONG: u32 = u32::MAX;

/// A decoder's tables, kept from chunk to chunk.
pub(super) struct Tables {
    /// Each symbol's code length.
    lengths: Vec<u8>,
    /// By the next `TABLE_BITS` bits: `symbol << 6 | length` for a short
    /// code, [`LONG`] where a longer code begins, 0 where none does.
    table: Vec<u32>,
    /// Long codes' symbols in code order within each length.
    long_symbols: Vec<u32>,
}

impl Default for Tables {
    fn default() -> Tables {
        Tables {
            lengths: vec![0; SYMBOLS],
            table: vec![0; 1 << TABLE_BITS],
            long_symbols: Vec::new(),
        }
    }
}

/// The first code and count of codes of each length, and where a long
/// length's symbols start in `long_symbols`.
struct Canonical {
    first: [u64; MAX_LENGTH + 1],
    count: [u64; MAX_LENGTH + 1],
    offset: [usize; MAX_LENGTH + 1],
    longest: usize,
}

/// Reads bits most significant first from bytes, refusing to read past
/// them.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    buffer: u64,
    held: u32,
}

impl Bits<'_> {
    fn get(&mut self, n: u32) -> Result<u64, AssetError> {
        while self.held < n {
            let b = *self
                .bytes
                .get(self.at)
                .ok_or_else(|| bad("has a Huffman table cut short"))?;
            self.at += 1;
            self.buffer = (self.buffer << 8) | u64::from(b);
            self.held += 8;
        }
        self.held -= n;
        Ok((self.buffer >> self.held) & ((1 << n) - 1))
    }
}

/// Decodes `input` — a header, the code lengths and the code bits — to
/// exactly `out.len()` words.
pub(super) fn decode(input: &[u8], out: &mut [u16], tables: &mut Tables) -> Result<(), AssetError> {
    if input.len() < 20 {
        return if out.is_empty() {
            Ok(())
        } else {
            Err(bad("has a Huffman block cut short"))
        };
    }
    let u32_at =
        |i: usize| u32::from_le_bytes([input[i], input[i + 1], input[i + 2], input[i + 3]]);
    let (min, max) = (u32_at(0) as usize, u32_at(4) as usize);
    let bits = u64::from(u32_at(12));
    if min > max || max >= SYMBOLS {
        return Err(bad("has a Huffman table of bad range"));
    }
    let mut reader = Bits {
        bytes: &input[20..],
        at: 0,
        buffer: 0,
        held: 0,
    };
    unpack_lengths(&mut reader, min, max, &mut tables.lengths)?;
    let data = &input[20 + reader.at..];
    if bits > data.len() as u64 * 8 {
        return Err(bad("has Huffman bits past its block"));
    }
    let canonical = build(tables, min, max)?;
    // The code bits padded so that a read past them sees zeros.
    let mut padded = Vec::with_capacity(data.len() + 16);
    padded.extend_from_slice(&data[..bits.div_ceil(8) as usize]);
    padded.extend_from_slice(&[0; 16]);
    run(&padded, bits, max as u32, &canonical, tables, out)
}

/// The code lengths of symbols `min ..= max`: six bits each, 59 to 62 a
/// run of 2 to 5 zero lengths, 63 then eight bits a run of 6 to 261.
fn unpack_lengths(
    reader: &mut Bits<'_>,
    min: usize,
    max: usize,
    lengths: &mut [u8],
) -> Result<(), AssetError> {
    const SHORT_RUN: u64 = 59;
    const LONG_RUN: u64 = 63;
    let mut s = min;
    while s <= max {
        let l = reader.get(6)?;
        if l == LONG_RUN {
            let run = reader.get(8)? as usize + 6;
            if s + run > max + 1 {
                return Err(bad("has a Huffman table run past its range"));
            }
            lengths[s..s + run].fill(0);
            s += run;
        } else if l >= SHORT_RUN {
            let run = (l - SHORT_RUN) as usize + 2;
            if s + run > max + 1 {
                return Err(bad("has a Huffman table run past its range"));
            }
            lengths[s..s + run].fill(0);
            s += run;
        } else {
            lengths[s] = l as u8;
            s += 1;
        }
    }
    Ok(())
}

/// Assigns the canonical codes — longer codes numerically lower, codes of
/// one length in symbol order — and builds the lookup table.
fn build(tables: &mut Tables, min: usize, max: usize) -> Result<Canonical, AssetError> {
    let lengths = &tables.lengths[min..=max];
    let mut count = [0u64; MAX_LENGTH + 1];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    let mut first = [0u64; MAX_LENGTH + 1];
    let mut c = 0u64;
    for l in (1..=MAX_LENGTH).rev() {
        first[l] = c;
        c = (c + count[l]) >> 1;
    }
    for l in 1..=MAX_LENGTH {
        if count[l] > 0 && (first[l] + count[l] - 1) >> l != 0 {
            return Err(bad("has a Huffman code longer than its length"));
        }
    }
    let longest = (1..=MAX_LENGTH).rev().find(|&l| count[l] > 0).unwrap_or(0);
    let mut offset = [0usize; MAX_LENGTH + 1];
    let mut total = 0usize;
    for l in (TABLE_BITS as usize + 1)..=MAX_LENGTH {
        offset[l] = total;
        total += count[l] as usize;
    }
    tables.table.fill(0);
    tables.long_symbols.clear();
    tables.long_symbols.resize(total, 0);
    let mut next = first;
    let mut placed = [0usize; MAX_LENGTH + 1];
    for (i, &l) in lengths.iter().enumerate() {
        let l = usize::from(l);
        if l == 0 {
            continue;
        }
        let symbol = (min + i) as u32;
        let code = next[l];
        next[l] += 1;
        if l <= TABLE_BITS as usize {
            let shift = TABLE_BITS as usize - l;
            let start = (code << shift) as usize;
            for e in &mut tables.table[start..start + (1 << shift)] {
                if *e != 0 {
                    return Err(bad("has overlapping Huffman codes"));
                }
                *e = symbol << 6 | l as u32;
            }
        } else {
            let e = &mut tables.table[(code >> (l - TABLE_BITS as usize)) as usize];
            if *e != 0 && *e != LONG {
                return Err(bad("has overlapping Huffman codes"));
            }
            *e = LONG;
            tables.long_symbols[offset[l] + placed[l]] = symbol;
            placed[l] += 1;
        }
    }
    Ok(Canonical {
        first,
        count,
        offset,
        longest,
    })
}

/// The 64 bits from bit `at` of `padded`.
#[inline(always)]
fn window(padded: &[u8], at: u64) -> u64 {
    let byte = (at >> 3) as usize;
    let wide = u128::from_be_bytes(padded[byte..byte + 16].try_into().unwrap_or([0; 16]));
    (wide >> (64 - (at & 7))) as u64
}

/// Decodes `bits` code bits to `out`, the symbol `run` repeating.
fn run(
    padded: &[u8],
    bits: u64,
    run: u32,
    canonical: &Canonical,
    tables: &Tables,
    out: &mut [u16],
) -> Result<(), AssetError> {
    let mut at = 0u64;
    let mut o = 0usize;
    while at < bits {
        let w = window(padded, at);
        let e = tables.table[(w >> (64 - TABLE_BITS)) as usize];
        let (symbol, length) = if e == LONG {
            long(w, canonical, tables)?
        } else if e != 0 {
            (e >> 6, u64::from(e & 63))
        } else {
            return Err(bad("has a bad Huffman code"));
        };
        at += length;
        if at > bits {
            return Err(bad("has a Huffman code past its bits"));
        }
        if symbol == run {
            if at + 8 > bits {
                return Err(bad("has a Huffman run past its bits"));
            }
            let n = (window(padded, at) >> 56) as usize;
            at += 8;
            let Some(&previous) = o.checked_sub(1).and_then(|p| out.get(p)) else {
                return Err(bad("has a Huffman run with nothing to repeat"));
            };
            let to = out
                .get_mut(o..o + n)
                .ok_or_else(|| bad("has more Huffman words than its chunk"))?;
            to.fill(previous);
            o += n;
        } else {
            *out.get_mut(o)
                .ok_or_else(|| bad("has more Huffman words than its chunk"))? = symbol as u16;
            o += 1;
        }
    }
    if o != out.len() {
        return Err(bad("has fewer Huffman words than its chunk"));
    }
    Ok(())
}

/// The long code at the top of `w`: the shortest length whose codes hold
/// its first bits.
#[cold]
fn long(w: u64, c: &Canonical, tables: &Tables) -> Result<(u32, u64), AssetError> {
    for l in (TABLE_BITS as usize + 1)..=c.longest {
        if c.count[l] == 0 {
            continue;
        }
        let v = w >> (64 - l);
        if v >= c.first[l] && v - c.first[l] < c.count[l] {
            let symbol = tables.long_symbols[c.offset[l] + (v - c.first[l]) as usize];
            return Ok((symbol, l as u64));
        }
    }
    Err(bad("has a bad Huffman code"))
}

/// A test-only encoder: the code lengths a frequency count gives, and the
/// block that [`decode`] reads.
#[cfg(test)]
pub(in crate::hdr::exr) mod encode {
    /// `words` Huffman coded with runs of repeats, as a block.
    pub(in crate::hdr::exr) fn encode(words: &[u16]) -> Vec<u8> {
        let mut freq = vec![0u64; super::SYMBOLS];
        for &w in words {
            freq[usize::from(w)] += 1;
        }
        let used: Vec<usize> = (0..1 << 16).filter(|&s| freq[s] > 0).collect();
        let Some(&min) = used.first() else {
            return Vec::new();
        };
        let run = used[used.len() - 1] + 1;
        // Runs: a word repeated more than a few times is the word then the
        // run symbol and a count.
        let mut symbols: Vec<(usize, Option<u8>)> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = words[i];
            symbols.push((usize::from(w), None));
            let mut n = 0;
            while n < 255 && i + 1 + n < words.len() && words[i + 1 + n] == w {
                n += 1;
            }
            if n >= 2 {
                symbols.push((run, Some(n as u8)));
                i += n;
            }
            i += 1;
        }
        let mut freq = vec![0u64; run + 1];
        for &(s, _) in &symbols {
            freq[s] += 1;
        }
        freq[run] = freq[run].max(1);
        let lengths = lengths(&freq, 58);
        // Canonical codes as the decoder assigns them.
        let mut count = [0u64; 59];
        for &l in &lengths[min..=run] {
            count[usize::from(l)] += 1;
        }
        let mut next = [0u64; 59];
        let mut c = 0u64;
        for l in (1..=58).rev() {
            next[l] = c;
            c = (c + count[l]) >> 1;
        }
        let mut codes = vec![0u64; run + 1];
        for s in min..=run {
            let l = usize::from(lengths[s]);
            if l > 0 {
                codes[s] = next[l];
                next[l] += 1;
            }
        }
        // The code lengths, zero runs packed.
        let mut table = Writer::default();
        let mut s = min;
        while s <= run {
            if lengths[s] == 0 {
                let mut n = 0;
                while s + n <= run && lengths[s + n] == 0 && n < 261 {
                    n += 1;
                }
                if n >= 6 {
                    table.put(63, 6);
                    table.put((n - 6) as u64, 8);
                    s += n;
                    continue;
                } else if n >= 2 {
                    table.put(59 + (n - 2) as u64, 6);
                    s += n;
                    continue;
                }
            }
            table.put(u64::from(lengths[s]), 6);
            s += 1;
        }
        let table = table.finish();
        let mut data = Writer::default();
        for &(s, n) in &symbols {
            data.put(codes[s], u32::from(lengths[s]));
            if let Some(n) = n {
                data.put(u64::from(n), 8);
            }
        }
        let bits = data.bits;
        let data = data.finish();
        let mut out = Vec::new();
        for v in [min as u32, run as u32, table.len() as u32, bits as u32, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&table);
        out.extend_from_slice(&data);
        out
    }

    /// Code lengths of at most `limit` bits for symbols of `freq`, by the
    /// package-merge-free method of repeated halving: plain Huffman, the
    /// frequencies flattened until it fits.
    fn lengths(freq: &[u64], limit: u8) -> Vec<u8> {
        let mut f: Vec<u64> = freq.to_vec();
        loop {
            let l = huffman(&f);
            if l.iter().all(|&l| l <= limit) {
                return l;
            }
            for v in f.iter_mut().filter(|v| **v > 0) {
                *v = (*v >> 1).max(1);
            }
        }
    }

    fn huffman(freq: &[u64]) -> Vec<u8> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        let mut heap: BinaryHeap<Reverse<(u64, usize)>> = BinaryHeap::new();
        // Nodes: leaves are symbols, then internal nodes; parent links.
        let mut parent: Vec<usize> = Vec::new();
        let mut leaf = vec![usize::MAX; freq.len()];
        for (s, &f) in freq.iter().enumerate() {
            if f > 0 {
                leaf[s] = parent.len();
                heap.push(Reverse((f, parent.len())));
                parent.push(usize::MAX);
            }
        }
        if heap.len() == 1 {
            // One symbol still needs a one-bit code.
            let mut l = vec![0u8; freq.len()];
            for (s, &n) in leaf.iter().enumerate() {
                if n != usize::MAX {
                    l[s] = 1;
                }
            }
            return l;
        }
        while heap.len() > 1 {
            let Reverse((fa, a)) = heap.pop().unwrap();
            let Reverse((fb, b)) = heap.pop().unwrap();
            let n = parent.len();
            parent.push(usize::MAX);
            parent[a] = n;
            parent[b] = n;
            heap.push(Reverse((fa + fb, n)));
        }
        leaf.iter()
            .map(|&n| {
                if n == usize::MAX {
                    return 0;
                }
                let mut depth = 0u8;
                let mut k = n;
                while parent[k] != usize::MAX {
                    k = parent[k];
                    depth += 1;
                }
                depth
            })
            .collect()
    }

    #[derive(Default)]
    struct Writer {
        bytes: Vec<u8>,
        buffer: u64,
        held: u32,
        bits: u64,
    }

    impl Writer {
        fn put(&mut self, v: u64, n: u32) {
            for i in (0..n).rev() {
                self.buffer = (self.buffer << 1) | ((v >> i) & 1);
                self.held += 1;
                if self.held == 8 {
                    self.bytes.push(self.buffer as u8);
                    self.buffer = 0;
                    self.held = 0;
                }
            }
            self.bits += u64::from(n);
        }

        fn finish(mut self) -> Vec<u8> {
            if self.held > 0 {
                self.bytes.push((self.buffer << (8 - self.held)) as u8);
            }
            self.bytes
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(words: &[u16]) {
        let block = encode::encode(words);
        let mut out = vec![0u16; words.len()];
        decode(&block, &mut out, &mut Tables::default()).expect("decodes");
        assert_eq!(out, words);
    }

    #[test]
    fn coded_words_come_back() {
        round_trip(&[7; 1000]);
        round_trip(
            &(0..5000u32)
                .map(|i| (i * i % 977) as u16)
                .collect::<Vec<_>>(),
        );
        // Skewed frequencies give long codes: a Fibonacci-like spread.
        let mut words = Vec::new();
        let (mut a, mut b) = (1u64, 1u64);
        for s in 0..40u16 {
            for _ in 0..a.min(20_000) {
                words.push(s * 1000);
            }
            (a, b) = (b, a + b);
        }
        let mut state = 1u32;
        for w in words.iter_mut().step_by(3) {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            *w ^= (state >> 20) as u16 & 1;
        }
        round_trip(&words);
        round_trip(&[0, 65535, 0, 65535, 1, 2, 3]);
    }

    #[test]
    fn broken_blocks_are_errors() {
        let words: Vec<u16> = (0..3000u32).map(|i| (i % 300) as u16 * 3).collect();
        let block = encode::encode(&words);
        let mut out = vec![0u16; words.len()];
        let mut tables = Tables::default();
        for end in 0..block.len() {
            assert!(
                decode(&block[..end], &mut out, &mut tables).is_err(),
                "{end}"
            );
        }
        for i in 0..block.len() {
            for bit in [0x01, 0x10, 0x80] {
                let mut b = block.clone();
                b[i] ^= bit;
                let _ = decode(&b, &mut out, &mut tables);
            }
        }
        // Too many or too few words expected.
        assert!(decode(&block, &mut vec![0; words.len() + 1], &mut tables).is_err());
        assert!(decode(&block, &mut vec![0; words.len() - 1], &mut tables).is_err());
        // Ranges and lengths that cannot be.
        let mut b = block.clone();
        b[4..8].copy_from_slice(&70_000u32.to_le_bytes());
        assert!(decode(&b, &mut out, &mut tables).is_err());
        let mut b = block.clone();
        b[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&b, &mut out, &mut tables).is_err());
        // Two one-bit codes and one two-bit code overlap.
        let mut b = Vec::new();
        for v in [0u32, 2, 1, 8, 0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[0b0000_0100, 0b0001_0000, 0b1000_0000, 0xff]);
        assert!(decode(&b, &mut [0u16; 4], &mut tables).is_err());
    }
}
