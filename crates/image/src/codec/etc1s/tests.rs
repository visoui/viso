//! The ETC1S decoder on streams a small writer here makes: Huffman codes
//! short and long, stored codes, codebooks, and an image using every
//! endpoint prediction, the selector history and a run; and on garbage.

use super::huffman::{Bits, Huffman};
use super::*;

/// A writer of the bit stream the decoder reads, low bit first.
#[derive(Default)]
struct Writer {
    bytes: Vec<u8>,
    bits: usize,
}

impl Writer {
    fn put(&mut self, value: u32, n: u32) {
        for i in 0..n {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let bit = (value >> i) & 1;
            *self.bytes.last_mut().expect("a byte") |= (bit as u8) << (self.bits % 8);
            self.bits += 1;
        }
    }

    /// Symbol `sym` of the code of `lengths`, its code's top bit first.
    fn put_symbol(&mut self, lengths: &[u8], sym: usize) {
        let (code, len) = canonical(lengths)[sym];
        assert!(len > 0, "symbol {sym} has no code");
        for i in (0..len).rev() {
            self.put((code >> i) & 1, 1);
        }
    }

    /// The start of a stored code of `symbols` symbols: the count, then a
    /// length code giving the 21 length symbols 4 or 5 bits, which it
    /// returns.
    fn put_length_code(&mut self, symbols: usize) -> Vec<u8> {
        let length_code: Vec<u8> = (0..21).map(|i| if i < 11 { 4 } else { 5 }).collect();
        let order = [
            17, 18, 19, 20, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15, 16,
        ];
        self.put(symbols as u32, 14);
        self.put(21, 5);
        for at in order {
            self.put(u32::from(length_code[at]), 3);
        }
        length_code
    }

    /// The code of `lengths` as stored, each length a literal.
    fn put_code(&mut self, lengths: &[u8]) {
        let length_code = self.put_length_code(lengths.len());
        for &l in lengths {
            self.put_symbol(&length_code, usize::from(l));
        }
    }
}

/// Each symbol's canonical code and length.
fn canonical(lengths: &[u8]) -> Vec<(u32, u32)> {
    let mut count = [0u32; 32];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 32];
    let mut code = 0;
    for l in 1..32 {
        code = (code + count[l - 1]) << 1;
        next[l] = code;
    }
    lengths
        .iter()
        .map(|&l| {
            let l = usize::from(l);
            let c = next[l];
            next[l] += 1;
            (c, l as u32)
        })
        .collect()
}

/// `n` lengths of `len` bits: a complete code of `n = 2^len` symbols.
fn flat(n: usize, len: u8) -> Vec<u8> {
    vec![len; n]
}

#[test]
fn huffman_codes_decode_what_they_code() {
    // Short codes, codes through the tree past the one-step lookup, and a
    // single symbol, which takes one bit.
    let mut long = vec![1u8];
    long.extend((2..=15).map(|l| l as u8));
    long.push(15);
    let cases = [vec![2, 2, 2, 3, 3], long, vec![0, 0, 1, 0], flat(64, 6)];
    for lengths in cases {
        let code = Huffman::new(&lengths).expect("a prefix code");
        let used: Vec<usize> = (0..lengths.len()).filter(|&s| lengths[s] > 0).collect();
        let mut w = Writer::default();
        let message: Vec<usize> = (0..200)
            .map(|i| used[(i * 7 + i / 3) % used.len()])
            .collect();
        for &s in &message {
            w.put_symbol(&lengths, s);
        }
        let mut bits = Bits::new(&w.bytes);
        for &s in &message {
            assert_eq!(bits.symbol(&code), Some(s as u32), "{lengths:?}");
        }
        assert!(!bits.overran());
        // Past the last byte's spare bits, the reader notes it overran.
        for _ in 0..9 {
            let _ = bits.symbol(&code);
        }
        assert!(bits.overran());
    }
}

#[test]
fn lengths_that_are_no_prefix_code_are_refused() {
    // Oversubscribed, undersubscribed, and a length past the longest.
    assert!(Huffman::new(&[1, 1, 1]).is_none());
    assert!(Huffman::new(&[2, 2, 2]).is_none());
    assert!(Huffman::new(&[0, 0]).is_none());
    assert!(Huffman::new(&[32, 1]).is_none());
    assert!(Huffman::new(&[1, 1]).is_some());
}

#[test]
fn stored_codes_read_back() {
    let lengths: Vec<u8> = [vec![0; 40], vec![4; 16], vec![0; 200]].concat();
    let mut w = Writer::default();
    w.put_code(&lengths);
    w.put_symbol(&lengths, 47);
    let mut bits = Bits::new(&w.bytes);
    let code = Huffman::read(&mut bits).expect("reads");
    assert_eq!(code.symbols(), 256);
    assert_eq!(bits.symbol(&code), Some(47));
    // An empty code; a length code that is no prefix code; a stored count
    // past the length symbols; a repeat with nothing to repeat; lengths
    // running past the symbols.
    let mut bits = Bits::new(&[0, 0]);
    assert_eq!(Huffman::read(&mut bits).map(|c| c.symbols()), Some(0));
    let mut w = Writer::default();
    w.put(4, 14);
    w.put(21, 5);
    for _ in 0..21 {
        w.put(1, 3);
    }
    assert!(Huffman::read(&mut Bits::new(&w.bytes)).is_none());
    let mut w = Writer::default();
    w.put(4, 14);
    w.put(30, 5);
    assert!(Huffman::read(&mut Bits::new(&w.bytes)).is_none());
    let mut w = Writer::default();
    let length_code = w.put_length_code(4);
    w.put_symbol(&length_code, 19);
    assert!(Huffman::read(&mut Bits::new(&w.bytes)).is_none());
    let mut w = Writer::default();
    let length_code = w.put_length_code(4);
    w.put_symbol(&length_code, 2);
    w.put_symbol(&length_code, 19);
    w.put(3, 2);
    assert!(Huffman::read(&mut Bits::new(&w.bytes)).is_none());
}

#[test]
fn a_selector_set_names_the_texels_etc1_decodes() {
    // Endpoint gray 16 (132 in 8 bits), table 0: the four selectors are
    // 132 - 8, - 2, + 2, + 8.
    let top: u32 = 16 << 27 | 16 << 19 | 16 << 11 | 2;
    let rows = [0b11_10_01_00, 0b00_01_10_11, 0b01_01_01_01, 0b10_00_11_00];
    let block = (u64::from(top) << 32 | u64::from(selector_word(rows))).to_be_bytes();
    let texels = decode_etc2_rgb(&block);
    let levels = [124, 130, 134, 140];
    for (y, row) in rows.iter().enumerate() {
        for x in 0..4 {
            let l = levels[usize::from(row >> (2 * x) & 3)];
            assert_eq!(texels[y * 4 + x], [l, l, l, 255], "texel {x},{y}");
        }
    }
}

/// The codebooks of [`test_codebooks`]: endpoints of (r, g, b, table), and
/// selector sets' rows.
const ENDPOINTS: [[u32; 4]; 3] = [[16, 16, 16, 0], [31, 0, 8, 3], [2, 20, 30, 7]];
const SELECTORS: [[u8; 4]; 2] = [[0x00, 0x55, 0xaa, 0xff], [0xe4, 0x1b, 0x4e, 0xb1]];
const HISTORY: u32 = 4;

/// Each code an image is coded by: endpoint predictions (256 group
/// symbols and the repeat), endpoint steps, selectors (the codebook's, the
/// history's, the run), run lengths.
fn image_codes() -> [Vec<u8>; 4] {
    let mut prediction = vec![9u8; 256];
    prediction.push(1);
    [
        prediction,
        vec![2; 4],
        vec![2, 2, 3, 3, 3, 4, 4],
        flat(64, 6),
    ]
}

/// The coded codebooks and tables: endpoints, selectors (raw), tables.
fn test_codebooks() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let mut e = Writer::default();
    for _ in 0..3 {
        e.put_code(&flat(32, 5));
    }
    e.put_code(&flat(8, 3));
    e.put(0, 1);
    let (mut last, mut last_table) = ([16u32; 3], 0u32);
    for [r, g, b, t] in ENDPOINTS {
        e.put_symbol(&flat(8, 3), ((t + 8 - last_table) & 7) as usize);
        last_table = t;
        for (k, v) in [r, g, b].into_iter().enumerate() {
            e.put_symbol(&flat(32, 5), ((v + 32 - last[k]) & 31) as usize);
            last[k] = v;
        }
    }
    let mut s = Writer::default();
    s.put(0, 1);
    s.put(0, 1);
    s.put(1, 1);
    for set in SELECTORS {
        for row in set {
            s.put(u32::from(row), 8);
        }
    }
    let mut t = Writer::default();
    for code in image_codes() {
        t.put_code(&code);
    }
    t.put(HISTORY, 13);
    (e.bytes, s.bytes, t.bytes)
}

fn block(endpoint: usize, selector: usize) -> [u8; 8] {
    let [r, g, b, t] = ENDPOINTS[endpoint];
    let top = r << 27 | g << 19 | b << 11 | t << 5 | t << 2 | 2;
    (u64::from(top) << 32 | u64::from(selector_word(SELECTORS[selector]))).to_be_bytes()
}

#[test]
fn an_image_decodes_through_every_prediction_the_history_and_a_run() {
    let (e, s, t) = test_codebooks();
    let books = Codebooks::new(3, &e, 2, &s, &t).expect("decodes");
    let [prediction, step, selector, run] = image_codes();
    // 3 × 2 blocks. The first group: a step, left, upper, upper left; the
    // second: a step, (none), left.
    let mut w = Writer::default();
    w.put_symbol(&prediction, 0b10_01_00_11);
    w.put_symbol(&step, 2); // endpoint 2
    w.put_symbol(&selector, 1); // selector 1, joining the history
    w.put_symbol(&selector, 2 + 2); // history slot 2: selector 1
    w.put_symbol(&prediction, 0b00_00_00_11);
    w.put_symbol(&step, 2); // endpoint 2 + 2 - 3 = 1
    w.put_symbol(&selector, 2 + 4); // a run of 3 from history slot 0
    w.put_symbol(&run, 0);
    w.put_symbol(&selector, 1); // selector 1, after the run
    let mut out = vec![0u8; 6 * 8];
    books.decode(3, 2, &w.bytes, &mut out).expect("decodes");
    // The run repeats history slot 0, still selector 0.
    let expect = [
        block(2, 1),
        block(2, 1),
        block(1, 0),
        block(2, 0),
        block(2, 0),
        block(2, 1),
    ];
    assert_eq!(out, expect.as_flattened());
    // The same stream cut short reads past its end.
    let cut = &w.bytes[..w.bytes.len() - 2];
    assert!(books.decode(3, 2, cut, &mut out).is_none());
    // A first block predicted from the left or from above, or a step past
    // the codebook (one endpoint).
    for p in [0, 1, 2] {
        let mut w = Writer::default();
        w.put_symbol(&prediction, p);
        assert!(books.decode(1, 1, &w.bytes, &mut out[..8]).is_none());
    }
    let mut w = Writer::default();
    w.put_symbol(&prediction, 3);
    w.put_symbol(&step, 3);
    w.put_symbol(&selector, 0);
    assert!(books.decode(1, 1, &w.bytes, &mut out[..8]).is_some());
    let one = Codebooks::new(1, &e, 2, &s, &t).expect("decodes");
    assert!(one.decode(1, 1, &w.bytes, &mut out[..8]).is_none());
    // A history slot past the history (one selector set: symbol 6 is slot
    // 5), and a run past the image.
    let mut w = Writer::default();
    w.put_symbol(&prediction, 3);
    w.put_symbol(&step, 0);
    w.put_symbol(&selector, 6);
    let one = Codebooks::new(3, &e, 1, &s, &t).expect("decodes");
    assert!(one.decode(1, 1, &w.bytes, &mut out[..8]).is_none());
    let mut w = Writer::default();
    w.put_symbol(&prediction, 3);
    w.put_symbol(&step, 0);
    w.put_symbol(&selector, 6);
    w.put_symbol(&run, 5);
    assert!(books.decode(1, 1, &w.bytes, &mut out[..8]).is_none());
}

#[test]
fn malformed_codebooks_are_refused() {
    let (e, s, t) = test_codebooks();
    assert!(Codebooks::new(3, &e, 2, &s, &t).is_some());
    // No entries, cut streams, a global or hybrid selector codebook.
    assert!(Codebooks::new(0, &e, 2, &s, &t).is_none());
    assert!(Codebooks::new(3, &e, 0, &s, &t).is_none());
    assert!(Codebooks::new(3, &e[..e.len() - 1], 2, &s, &t).is_none());
    assert!(Codebooks::new(3, &e, 2, &s[..s.len() - 1], &t).is_none());
    assert!(Codebooks::new(3, &e, 2, &s, &t[..t.len() - 1]).is_none());
    for flag in [1, 2] {
        let mut s = s.clone();
        s[0] |= flag;
        assert!(Codebooks::new(3, &e, 2, &s, &t).is_none());
    }
    // Garbage of every kind: refused or read, never a panic.
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..2000 {
        let n = (next() % 64) as usize;
        let junk: Vec<u8> = (0..n).map(|_| next() as u8).collect();
        let books = Codebooks::new(3, &junk, 2, &s, &junk);
        let _ = Codebooks::new(1 + (next() % 300) as usize, &junk, 1, &junk, &t);
        if let Some(books) = books {
            let mut out = vec![0u8; 4 * 8];
            let _ = books.decode(2, 2, &junk, &mut out);
        }
        let books = Codebooks::new(3, &e, 2, &s, &t).expect("decodes");
        let mut out = vec![0u8; 12 * 8];
        let _ = books.decode(4, 3, &junk, &mut out);
    }
}

#[test]
fn texels_take_alpha_from_the_alpha_blocks_green_and_skip_past_the_edge() {
    // A 5 × 3 image: two blocks across, one down.
    let color = [block(1, 0), block(2, 1)];
    let alpha = [block(0, 1), block(2, 0)];
    let rgba =
        etc1s_to_rgba(5, 3, color.as_flattened(), Some(alpha.as_flattened())).expect("decodes");
    assert_eq!(rgba.len(), 5 * 3 * 4);
    for y in 0..3 {
        for x in 0..5 {
            let (b, t) = (x / 4, y * 4 + x % 4);
            let c = decode_etc2_rgb(&color[b])[t];
            let a = decode_etc2_rgb(&alpha[b])[t][1];
            let at = (y * 5 + x) * 4;
            assert_eq!(rgba[at..at + 4], [c[0], c[1], c[2], a]);
        }
    }
    let opaque = etc1s_to_rgba(5, 3, color.as_flattened(), None).expect("decodes");
    assert!(opaque.as_chunks::<4>().0.iter().all(|t| t[3] == 255));
    assert!(etc1s_to_rgba(5, 5, color.as_flattened(), None).is_none());
    assert!(etc1s_to_rgba(5, 3, color.as_flattened(), Some(&[0; 8])).is_none());
}
