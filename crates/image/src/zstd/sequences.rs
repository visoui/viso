//! A compressed block's sequences: each copies some literals, then a match
//! from earlier in the frame's output. Their literal lengths, match lengths
//! and offsets are coded with three finite-state tables, each given in the
//! block, predefined, a single repeated code, or kept from the previous
//! block.

use super::ZstdError;
use super::bits::Backward;
use super::fse::{self, Cell, MAX_STATES};

/// The code tables: base values and extra bits by code, the largest code,
/// the largest accuracy a described table may have, and the predefined
/// table's counts and accuracy.
struct Kind {
    base: &'static [u32],
    extra: &'static [u8],
    max_log: u32,
    predefined: &'static [i16],
    predefined_log: u32,
}

const LITERAL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64,
    128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536,
];
const LITERAL_EXTRA: [u8; 36] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11,
    12, 13, 14, 15, 16,
];
const LITERAL_PREDEFINED: [i16; 36] = [
    4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1,
    -1, -1, -1, -1,
];

const MATCH_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
    28, 29, 30, 31, 32, 33, 34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027,
    2051, 4099, 8195, 16387, 32771, 65539,
];
const MATCH_EXTRA: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
const MATCH_PREDEFINED: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];

/// An offset code `c` stands for `2^c` plus `c` extra bits.
const OFFSET_BASE: [u32; 32] = {
    let mut base = [0; 32];
    let mut c = 0;
    while c < 32 {
        base[c] = 1 << c;
        c += 1;
    }
    base
};
const OFFSET_EXTRA: [u8; 32] = {
    let mut extra = [0; 32];
    let mut c = 0;
    while c < 32 {
        extra[c] = c as u8;
        c += 1;
    }
    extra
};
const OFFSET_PREDEFINED: [i16; 29] = [
    1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
];

const LITERALS: Kind = Kind {
    base: &LITERAL_BASE,
    extra: &LITERAL_EXTRA,
    max_log: 9,
    predefined: &LITERAL_PREDEFINED,
    predefined_log: 6,
};
const MATCHES: Kind = Kind {
    base: &MATCH_BASE,
    extra: &MATCH_EXTRA,
    max_log: 9,
    predefined: &MATCH_PREDEFINED,
    predefined_log: 6,
};
const OFFSETS: Kind = Kind {
    base: &OFFSET_BASE,
    extra: &OFFSET_EXTRA,
    max_log: 8,
    predefined: &OFFSET_PREDEFINED,
    predefined_log: 5,
};

/// One decoding state with its code resolved: the value is `base` plus
/// `extra` bits, the next state `next` plus `bits` bits.
#[derive(Clone, Copy, Default)]
struct Entry {
    base: u32,
    extra: u8,
    bits: u8,
    next: u16,
}

/// A decoding table for one of the three codes.
struct Table {
    entries: Box<[Entry; MAX_STATES]>,
    log: u32,
    ready: bool,
}

impl Table {
    fn new() -> Self {
        Self {
            entries: Box::new([Entry::default(); MAX_STATES]),
            log: 0,
            ready: false,
        }
    }

    /// Sets the table up as the block's `mode` says, from the description
    /// at the start of `src`; returns the bytes the description takes.
    fn read(&mut self, mode: u8, src: &[u8], kind: &Kind) -> Result<usize, ZstdError> {
        match mode {
            0 => {
                self.spread(kind.predefined, kind.predefined_log, kind)?;
                Ok(0)
            }
            1 => {
                let code = usize::from(*src.first().ok_or(ZstdError("sequences truncated"))?);
                if code >= kind.base.len() {
                    return Err(ZstdError("sequence code out of range"));
                }
                self.entries[0] = Entry {
                    base: kind.base[code],
                    extra: kind.extra[code],
                    bits: 0,
                    next: 0,
                };
                self.log = 0;
                self.ready = true;
                Ok(1)
            }
            2 => {
                let mut counts = [0i16; 256];
                let (log, symbols, used) =
                    fse::read_counts(src, kind.max_log, kind.base.len() - 1, &mut counts)?;
                self.spread(&counts[..symbols], log, kind)?;
                Ok(used)
            }
            _ => {
                if !self.ready {
                    return Err(ZstdError("sequences reuse a table never given"));
                }
                Ok(0)
            }
        }
    }

    fn spread(&mut self, counts: &[i16], log: u32, kind: &Kind) -> Result<(), ZstdError> {
        let mut cells = [Cell::default(); MAX_STATES];
        fse::build(counts, log, &mut cells)?;
        for (entry, cell) in self.entries.iter_mut().zip(&cells[..1 << log]) {
            let code = usize::from(cell.symbol);
            *entry = Entry {
                base: kind.base[code],
                extra: kind.extra[code],
                bits: cell.bits,
                next: cell.base,
            };
        }
        self.log = log;
        self.ready = true;
        Ok(())
    }
}

/// The frame's sequence decoding state: the three tables and the three
/// most recent offsets.
pub(super) struct Sequences {
    literals: Table,
    offsets: Table,
    matches: Table,
    repeat: [usize; 3],
}

impl Sequences {
    pub(super) fn new() -> Self {
        Self {
            literals: Table::new(),
            offsets: Table::new(),
            matches: Table::new(),
            repeat: [1, 4, 8],
        }
    }

    /// Forgets the tables and offsets, as a new frame starts.
    pub(super) fn reset(&mut self) {
        self.literals.ready = false;
        self.offsets.ready = false;
        self.matches.ready = false;
        self.repeat = [1, 4, 8];
    }

    /// Runs the sequences section `src` of a block: its literals are
    /// `lits[..count]` (with 32 bytes of slack after them), its output goes
    /// to `out` from `*pos`, and its matches reach back to `frame`, where
    /// the frame's output starts.
    pub(super) fn run(
        &mut self,
        src: &[u8],
        lits: &[u8],
        count: usize,
        out: &mut [u8],
        pos: &mut usize,
        frame: usize,
    ) -> Result<(), ZstdError> {
        let b0 = *src.first().ok_or(ZstdError("sequences truncated"))?;
        let byte = |i: usize| -> Result<usize, ZstdError> {
            src.get(i)
                .map(|&b| usize::from(b))
                .ok_or(ZstdError("sequences truncated"))
        };
        let (n, mut at) = match b0 {
            0 => {
                if src.len() != 1 {
                    return Err(ZstdError("bytes after an empty sequences section"));
                }
                return copy_rest(lits, 0, count, out, pos);
            }
            1..=127 => (usize::from(b0), 1),
            128..=254 => (((usize::from(b0) - 128) << 8) + byte(1)?, 2),
            255 => (byte(1)? + (byte(2)? << 8) + 0x7f00, 3),
        };
        let modes = byte(at)? as u8;
        at += 1;
        if modes & 3 != 0 {
            return Err(ZstdError("reserved sequence mode bits set"));
        }
        at += self.literals.read(modes >> 6, &src[at..], &LITERALS)?;
        at += self.offsets.read((modes >> 4) & 3, &src[at..], &OFFSETS)?;
        at += self.matches.read((modes >> 2) & 3, &src[at..], &MATCHES)?;
        let bits = Backward::new(&src[at..])?;
        let lit = self.execute(bits, n, (lits, count), out, pos, frame)?;
        copy_rest(lits, lit, count, out, pos)
    }

    /// Decodes the `n` sequences of `bits` and runs each as it comes: its
    /// literals from `lits` (the bytes, with slack, and how many are the
    /// block's), then its match. Returns the literals used. Kept apart so
    /// that its state stays in registers.
    #[inline(never)]
    fn execute(
        &mut self,
        mut bits: Backward<'_>,
        n: usize,
        (lits, count): (&[u8], usize),
        out: &mut [u8],
        pos: &mut usize,
        frame: usize,
    ) -> Result<usize, ZstdError> {
        let (ll_table, of_table, ml_table) = (
            &*self.literals.entries,
            &*self.offsets.entries,
            &*self.matches.entries,
        );
        bits.refill();
        let mut ll_state = bits.read(self.literals.log) as usize;
        let mut of_state = bits.read(self.offsets.log) as usize;
        let mut ml_state = bits.read(self.matches.log) as usize;
        let mut repeat = self.repeat;
        let mut lit = 0usize;
        let mut at = *pos;
        let len = out.len();
        for i in 0..n {
            // States stay below their table's size; the mask only spares
            // the bounds checks.
            let ll_entry = ll_table[ll_state & (MAX_STATES - 1)];
            let of_entry = of_table[of_state & (MAX_STATES - 1)];
            let ml_entry = ml_table[ml_state & (MAX_STATES - 1)];
            bits.refill();
            let offset_value =
                of_entry.base as usize + bits.read(u32::from(of_entry.extra)) as usize;
            let ml = ml_entry.base as usize + bits.read(u32::from(ml_entry.extra)) as usize;
            bits.refill();
            let ll = ll_entry.base as usize + bits.read(u32::from(ll_entry.extra)) as usize;

            let offset = if offset_value > 3 {
                let offset = offset_value - 3;
                repeat = [offset, repeat[0], repeat[1]];
                offset
            } else {
                match offset_value - 1 + usize::from(ll == 0) {
                    0 => repeat[0],
                    1 => {
                        repeat.swap(0, 1);
                        repeat[0]
                    }
                    2 => {
                        repeat = [repeat[2], repeat[0], repeat[1]];
                        repeat[0]
                    }
                    _ => {
                        // Zero when the latest offset is 1: refused below.
                        let offset = repeat[0] - 1;
                        repeat = [offset, repeat[0], repeat[1]];
                        offset
                    }
                }
            };

            if i + 1 < n {
                ll_state =
                    usize::from(ll_entry.next) + bits.read(u32::from(ll_entry.bits)) as usize;
                ml_state =
                    usize::from(ml_entry.next) + bits.read(u32::from(ml_entry.bits)) as usize;
                of_state =
                    usize::from(of_entry.next) + bits.read(u32::from(of_entry.bits)) as usize;
            }

            if ll > count - lit {
                return Err(ZstdError("sequence takes more literals than the block has"));
            }
            if ll + ml > len - at {
                return Err(ZstdError("output larger than expected"));
            }
            if at + ll + 16 <= len {
                // The literals have slack after them: copy whole chunks.
                let mut i = 0;
                while i < ll {
                    out[at + i..at + i + 16].copy_from_slice(&lits[lit + i..lit + i + 16]);
                    i += 16;
                }
            } else {
                out[at..at + ll].copy_from_slice(&lits[lit..lit + ll]);
            }
            at += ll;
            lit += ll;
            if offset == 0 || offset > at - frame {
                return Err(ZstdError("match before the start of the frame"));
            }
            copy_match(out, at, offset, ml);
            at += ml;
        }
        if bits.remaining() != 0 {
            return Err(ZstdError(
                "sequences stream does not end with its sequences",
            ));
        }
        self.repeat = repeat;
        *pos = at;
        Ok(lit)
    }
}

/// Copies the literals after the last sequence.
fn copy_rest(
    lits: &[u8],
    lit: usize,
    count: usize,
    out: &mut [u8],
    pos: &mut usize,
) -> Result<(), ZstdError> {
    let rest = count - lit;
    if rest > out.len() - *pos {
        return Err(ZstdError("output larger than expected"));
    }
    out[*pos..*pos + rest].copy_from_slice(&lits[lit..count]);
    *pos += rest;
    Ok(())
}

/// Copies `length` bytes from `offset` back to `at`, the copy overlapping
/// its own output when the offset is shorter than the length. Away from the
/// output's end it copies whole 16-byte chunks, writing up to 16 bytes past
/// the match, bytes that later output replaces.
#[inline(always)]
fn copy_match(out: &mut [u8], at: usize, offset: usize, length: usize) {
    let from = at - offset;
    if at + length + 16 > out.len() {
        if offset >= length {
            out.copy_within(from..from + length, at);
        } else {
            // The output repeats with the offset's period: each copy
            // doubles the run it copies from.
            let mut done = 0;
            while done < length {
                let n = (offset + done).min(length - done);
                out.copy_within(from..from + n, at + done);
                done += n;
            }
        }
        return;
    }
    if offset >= length && length > 64 {
        out.copy_within(from..from + length, at);
    } else if offset >= 16 || (offset >= length && length <= 16) {
        // Each chunk reads before where it writes, or only what the match
        // needs from before it.
        let mut i = 0;
        while i < length {
            out.copy_within(from + i..from + i + 16, at + i);
            i += 16;
        }
    } else if offset == 1 {
        let byte = out[from];
        out[at..at + length].fill(byte);
    } else {
        // A short period: the first 16 bytes one at a time, then chunks
        // from a whole number of periods back, at least 16 bytes.
        for j in 0..16 {
            out[at + j] = out[from + j];
        }
        let back = offset * 16usize.div_ceil(offset);
        let mut i = 16;
        while i < length {
            out.copy_within(at + i - back..at + i - back + 16, at + i);
            i += 16;
        }
    }
}
