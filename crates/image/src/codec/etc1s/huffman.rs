//! The bit stream ETC1S codebooks and images are coded in, and its canonical
//! Huffman codes.
//!
//! Bits run from bit 0 of byte 0 up; a field of `n` bits is read low bit
//! first. A Huffman code stores its code lengths, themselves Huffman-coded
//! by a code of the 21 length symbols (0–16, two zero runs and two repeats);
//! codes are canonical, assigned in symbol order within each length, and
//! read most significant bit first, so a table looks codes up bit-reversed:
//! codes up to [`FAST_BITS`] long in one step, longer ones down a tree.

/// The bits a code is looked up by in one step.
const FAST_BITS: u32 = 10;

/// The most symbols a code has.
const MAX_SYMBOLS: u32 = 1 << 14;

/// The longest code a table holds.
const MAX_CODE_LEN: usize = 31;

/// The length symbols: lengths 0–16, then the runs.
const LENGTH_SYMBOLS: usize = 21;
const SMALL_ZERO_RUN: u32 = 17;
const BIG_ZERO_RUN: u32 = 18;
const SMALL_REPEAT: u32 = 19;

/// The order a code's length-code lengths are stored in.
const LENGTH_ORDER: [usize; LENGTH_SYMBOLS] = [
    17, 18, 19, 20, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15, 16,
];

/// A reader of `data`'s bits. Past the end it reads zeros, and remembers
/// taking any.
pub(super) struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buf: u32,
    count: u32,
    /// How many of the buffer's bits, its top ones, lie past the end.
    pad: u32,
    overran: bool,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            at: 0,
            buf: 0,
            count: 0,
            pad: 0,
            overran: false,
        }
    }

    /// Whether more bits were taken than the data holds.
    pub(super) fn overran(&self) -> bool {
        self.overran
    }

    /// The buffer holding at least `n` bits, `n` at most 25.
    fn fill(&mut self, n: u32) {
        while self.count < n {
            let byte = match self.data.get(self.at) {
                Some(&b) => {
                    self.at += 1;
                    b
                }
                None => {
                    self.pad += 8;
                    0
                }
            };
            self.buf |= u32::from(byte) << self.count;
            self.count += 8;
        }
    }

    /// `n` bits taken from the buffer, which holds them.
    fn take(&mut self, n: u32) {
        self.buf = self.buf.checked_shr(n).unwrap_or(0);
        self.count -= n;
        if self.count < self.pad {
            self.overran = true;
            self.pad = self.count;
        }
    }

    /// The next `n` bits, `n` at most 25.
    pub(super) fn bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill(n);
        let v = self.buf & ((1 << n) - 1);
        self.take(n);
        v
    }

    /// A number in `chunk`-bit groups, low group first, each followed by a
    /// bit set where another group follows; at most 32 bits of value.
    pub(super) fn vlc(&mut self, chunk: u32) -> u32 {
        let mask = (1 << chunk) - 1;
        let (mut v, mut shift) = (0u32, 0u32);
        loop {
            let s = self.bits(chunk + 1);
            v |= (s & mask) << shift;
            shift += chunk;
            if s & (1 << chunk) == 0 || shift >= 32 {
                return v;
            }
        }
    }

    /// The next symbol of `code`; `None` for a code without symbols.
    pub(super) fn symbol(&mut self, code: &Huffman) -> Option<u32> {
        if code.lookup.is_empty() {
            return None;
        }
        self.fill(16);
        let entry = code.lookup[(self.buf & ((1 << FAST_BITS) - 1)) as usize];
        let (len, sym) = if entry >= 0 {
            (entry as u32 >> 16, entry as u32 & 0xffff)
        } else {
            let (mut len, mut node) = (FAST_BITS, entry);
            while node < 0 {
                if len >= self.count {
                    return None;
                }
                let bit = (self.buf >> len) & 1;
                node = code
                    .tree
                    .get((!node) as usize + bit as usize)
                    .copied()
                    .unwrap_or(0);
                len += 1;
            }
            (len, node as u32)
        };
        self.take(len);
        Some(sym)
    }
}

/// A canonical Huffman code ready to decode: a lookup by the next
/// [`FAST_BITS`] bits, each entry a symbol and its length (`len << 16 |
/// symbol`) or, negative, a tree node for a longer code; a node `n` has its
/// two children at `!n` and `!n + 1`. An entry no code reaches is zero:
/// symbol 0, no bits.
#[derive(Debug, Clone, Default)]
pub(super) struct Huffman {
    symbols: u32,
    lookup: Vec<i32>,
    tree: Vec<i32>,
}

impl Huffman {
    /// How many symbols the code has (those of length 0 counted): 0 for a
    /// stored empty code.
    pub(super) fn symbols(&self) -> u32 {
        self.symbols
    }

    /// The code of symbols of `lengths` (0 for a symbol not in it); `None`
    /// where the lengths do not make a prefix code — over- or undersubscribed
    /// unless one symbol alone has a length.
    pub(super) fn new(lengths: &[u8]) -> Option<Huffman> {
        if lengths.is_empty() {
            return Some(Huffman::default());
        }
        let mut per_len = [0u64; MAX_CODE_LEN + 1];
        for &l in lengths {
            *per_len.get_mut(usize::from(l))? += 1;
        }
        let mut next = [0u64; MAX_CODE_LEN + 1];
        let (mut used, mut total) = (0u64, 0u64);
        for l in 1..MAX_CODE_LEN {
            used += per_len[l];
            total = (total + per_len[l]) << 1;
            next[l + 1] = total;
        }
        if total != 1 << MAX_CODE_LEN && used != 1 {
            return None;
        }
        let fast = 1usize << FAST_BITS;
        let mut lookup = vec![0i32; fast];
        let mut tree = vec![0i32; lengths.len() * 2];
        let mut tree_next = -1i32;
        for (sym, &len) in lengths.iter().enumerate() {
            if len == 0 {
                continue;
            }
            let len = u32::from(len);
            let code = next[len as usize];
            next[len as usize] += 1;
            if code >> len != 0 {
                return None;
            }
            let mut rev = (code as u32).reverse_bits() >> (32 - len);
            if len <= FAST_BITS {
                let entry = (len << 16 | sym as u32) as i32;
                while (rev as usize) < fast {
                    if lookup[rev as usize] != 0 {
                        return None;
                    }
                    lookup[rev as usize] = entry;
                    rev += 1 << len;
                }
                continue;
            }
            let slot = rev as usize & (fast - 1);
            let mut node = lookup[slot];
            if node == 0 {
                lookup[slot] = tree_next;
                node = tree_next;
                tree_next -= 2;
            } else if node > 0 {
                return None;
            }
            rev >>= FAST_BITS - 1;
            for _ in FAST_BITS + 2..=len {
                rev >>= 1;
                node -= (rev & 1) as i32;
                let at = (-node - 1) as usize;
                if at >= tree.len() {
                    tree.resize(at + 1, 0);
                }
                match tree[at] {
                    0 => {
                        tree[at] = tree_next;
                        node = tree_next;
                        tree_next -= 2;
                    }
                    n if n < 0 => node = n,
                    _ => return None,
                }
            }
            rev >>= 1;
            node -= (rev & 1) as i32;
            let at = (-node - 1) as usize;
            if at >= tree.len() {
                tree.resize(at + 1, 0);
            }
            if tree[at] != 0 {
                return None;
            }
            tree[at] = sym as i32;
        }
        Some(Huffman {
            symbols: lengths.len() as u32,
            lookup,
            tree,
        })
    }

    /// A code as stored in `bits`: its symbol count (an empty code where
    /// zero), its length code, then its lengths. `None` for a malformed one.
    pub(super) fn read(bits: &mut Bits<'_>) -> Option<Huffman> {
        let symbols = bits.bits(14);
        if symbols == 0 {
            return Some(Huffman::default());
        }
        if symbols > MAX_SYMBOLS {
            return None;
        }
        let stored = bits.bits(5) as usize;
        if !(1..=LENGTH_SYMBOLS).contains(&stored) {
            return None;
        }
        let mut length_lengths = [0u8; LENGTH_SYMBOLS];
        for &at in &LENGTH_ORDER[..stored] {
            length_lengths[at] = bits.bits(3) as u8;
        }
        let length_code = Huffman::new(&length_lengths)?;
        let symbols = symbols as usize;
        let mut lengths = vec![0u8; symbols];
        let mut at = 0;
        while at < symbols {
            match bits.symbol(&length_code)? {
                l @ 0..=16 => {
                    lengths[at] = l as u8;
                    at += 1;
                }
                SMALL_ZERO_RUN => at += bits.bits(3) as usize + 3,
                BIG_ZERO_RUN => at += bits.bits(7) as usize + 11,
                run => {
                    let n = if run == SMALL_REPEAT {
                        bits.bits(2) + 3
                    } else {
                        bits.bits(7) + 7
                    };
                    let previous = *lengths.get(at.checked_sub(1)?)?;
                    if previous == 0 {
                        return None;
                    }
                    for _ in 0..n {
                        *lengths.get_mut(at)? = previous;
                        at += 1;
                    }
                }
            }
        }
        if at != symbols {
            return None;
        }
        Huffman::new(&lengths)
    }
}
