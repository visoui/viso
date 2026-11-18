//! Huffman tables: the typical ones the JPEG standard gives, one built for
//! an image's own symbol counts, and the codes a scan writes with either.

/// A Huffman table as a file records it: how many codes there are of each
/// length from 1 to 16 bits, then the symbols in order of their codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Table {
    pub(super) lengths: [u8; 16],
    pub(super) symbols: Vec<u8>,
}

impl Table {
    /// The standard's typical luminance DC table.
    pub(super) fn luma_dc() -> Table {
        Table::of(LUMA_DC_LENGTHS, &DC_SYMBOLS)
    }

    /// The standard's typical luminance AC table.
    pub(super) fn luma_ac() -> Table {
        Table::of(LUMA_AC_LENGTHS, &LUMA_AC_SYMBOLS)
    }

    /// The standard's typical chrominance DC table.
    pub(super) fn chroma_dc() -> Table {
        Table::of(CHROMA_DC_LENGTHS, &DC_SYMBOLS)
    }

    /// The standard's typical chrominance AC table.
    pub(super) fn chroma_ac() -> Table {
        Table::of(CHROMA_AC_LENGTHS, &CHROMA_AC_SYMBOLS)
    }

    fn of(lengths: [u8; 16], symbols: &[u8]) -> Table {
        Table {
            lengths,
            symbols: symbols.to_vec(),
        }
    }

    /// The table that codes symbols counted `counts` times in the fewest
    /// bits, no code longer than 16 bits and none all ones.
    ///
    /// The code lengths are a Huffman tree's over the counted symbols and
    /// one reserved symbol counted once, which takes the all-ones code of
    /// the longest length and is then dropped. Lengths over 16 are folded
    /// back the way the standard's code-length limit does: two codes at the
    /// longest length become one a bit shorter, and a shorter code splits in
    /// two to make room.
    pub(super) fn optimal(counts: &[u64; 256]) -> Table {
        const RESERVED: usize = 256;
        let mut freq = [0u64; 257];
        freq[..256].copy_from_slice(counts);
        freq[RESERVED] = 1;
        // A table with nothing to code still needs one code to be valid.
        if counts.iter().all(|&c| c == 0) {
            freq[0] = 1;
        }

        // The tree, merged two least frequent subtrees at a time. `next`
        // chains each subtree's symbols; `size` is each symbol's depth.
        let mut next = [usize::MAX; 257];
        let mut size = [0usize; 257];
        // The least frequent subtree, the higher symbol on a tie, then the
        // next least.
        while let Some(a) = least(&freq, usize::MAX) {
            let Some(b) = least(&freq, a) else {
                break;
            };
            freq[a] += freq[b];
            freq[b] = 0;
            let mut s = a;
            size[s] += 1;
            while next[s] != usize::MAX {
                s = next[s];
                size[s] += 1;
            }
            next[s] = b;
            let mut s = b;
            size[s] += 1;
            while next[s] != usize::MAX {
                s = next[s];
                size[s] += 1;
            }
        }

        // Codes per length, the longest folded down to 16 bits.
        let mut per_length = [0u32; 258];
        for &s in &size {
            if s > 0 {
                per_length[s] += 1;
            }
        }
        let mut longest = per_length.iter().rposition(|&n| n > 0).unwrap_or(0);
        while longest > 16 {
            while per_length[longest] > 0 {
                let mut j = longest - 2;
                while per_length[j] == 0 {
                    j -= 1;
                }
                per_length[longest] -= 2;
                per_length[longest - 1] += 1;
                per_length[j + 1] += 2;
                per_length[j] -= 1;
            }
            longest -= 1;
        }
        // The reserved symbol's code, the last of the longest length.
        while longest > 0 && per_length[longest] == 0 {
            longest -= 1;
        }
        per_length[longest] -= 1;

        let mut lengths = [0u8; 16];
        for (l, &n) in lengths.iter_mut().zip(&per_length[1..=16]) {
            *l = n as u8;
        }
        // Symbols by their tree depth, shallowest first; the lengths the
        // folding assigned go to them in that order.
        let mut symbols = Vec::new();
        for depth in 1..size.len() + 1 {
            for (symbol, &s) in size[..256].iter().enumerate() {
                if s == depth {
                    symbols.push(symbol as u8);
                }
            }
        }
        Table { lengths, symbols }
    }
}

/// The subtree of least nonzero frequency other than `except`, the highest
/// symbol on a tie.
fn least(freq: &[u64; 257], except: usize) -> Option<usize> {
    let mut best = None;
    let mut min = u64::MAX;
    for (i, &f) in freq.iter().enumerate() {
        if f > 0 && f <= min && i != except {
            min = f;
            best = Some(i);
        }
    }
    best
}

/// A table's code per symbol, ready to write: the code in the low 16 bits,
/// its length above them; zero for a symbol the table has no code for.
pub(super) struct Codes(pub(super) [u32; 256]);

impl Codes {
    /// The codes `table` assigns: canonical, each length's run of codes
    /// counting up from one more than the last code of the length before,
    /// doubled.
    pub(super) fn of(table: &Table) -> Codes {
        let mut codes = [0u32; 256];
        let mut code = 0u32;
        let mut symbols = table.symbols.iter();
        for (len, &n) in (1u32..).zip(&table.lengths) {
            for _ in 0..n {
                if let Some(&s) = symbols.next() {
                    codes[usize::from(s)] = len << 16 | code;
                }
                code += 1;
            }
            code <<= 1;
        }
        Codes(codes)
    }
}

const LUMA_DC_LENGTHS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const CHROMA_DC_LENGTHS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_SYMBOLS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const LUMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const LUMA_AC_SYMBOLS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const CHROMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const CHROMA_AC_SYMBOLS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// The lengths of `table`'s codes are a complete-or-less prefix code
    /// (Kraft sum at most 1, less than 1 so no code is all ones).
    fn check(table: &Table) {
        let total: usize = table.lengths.iter().map(|&n| usize::from(n)).sum();
        assert_eq!(total, table.symbols.len());
        let kraft: f64 = (1..=16)
            .map(|l| f64::from(table.lengths[l - 1]) / f64::from(1u32 << l))
            .sum();
        assert!(kraft < 1.0, "Kraft sum {kraft}");
    }

    #[test]
    fn standard_tables_are_prefix_codes() {
        for t in [
            Table::luma_dc(),
            Table::luma_ac(),
            Table::chroma_dc(),
            Table::chroma_ac(),
        ] {
            check(&t);
        }
        let codes = Codes::of(&Table::luma_dc());
        // Symbol 0 has the 2-bit code 00, symbol 1 the 3-bit code 010.
        assert_eq!(codes.0[0], 2 << 16);
        assert_eq!(codes.0[1], 3 << 16 | 0b010);
    }

    #[test]
    fn optimal_tables_hold_to_sixteen_bits() {
        // Fibonacci counts make the deepest tree there is.
        let mut counts = [0u64; 256];
        let (mut a, mut b) = (1u64, 1u64);
        for c in counts.iter_mut().take(60) {
            *c = a;
            (a, b) = (b, a + b);
        }
        let table = Table::optimal(&counts);
        check(&table);
        assert_eq!(table.symbols.len(), 60);
        // A single symbol gets a code too.
        let mut one = [0u64; 256];
        one[7] = 1000;
        let table = Table::optimal(&one);
        check(&table);
        assert_eq!(table.symbols, [7]);
        check(&Table::optimal(&[0; 256]));
    }

    #[test]
    fn optimal_tables_give_frequent_symbols_short_codes() {
        let mut counts = [0u64; 256];
        counts[0] = 1000;
        counts[1] = 10;
        counts[2] = 10;
        let table = Table::optimal(&counts);
        check(&table);
        assert_eq!(table.symbols[0], 0);
        assert_eq!(table.lengths[0], 1);
    }
}
