//! The LZW of TIFF: codes read most significant bit first, nine bits wide
//! at the start and one wider each time the table is a code short of
//! filling its width, up to twelve; 256 clears the table, 257 ends.

use super::{IngestResult, malformed};

const CLEAR: u16 = 256;
const END: u16 = 257;
const FIRST: u16 = 258;
const MAX_BITS: u32 = 12;

/// `data` decoded, `expect` bytes long at most (a hint to size the output).
pub fn decode(data: &[u8], expect: usize) -> IngestResult<Vec<u8>> {
    let mut out = Vec::with_capacity(expect);
    // Each entry: the code it extends, its last byte, its length. A
    // string is rebuilt by walking back through its prefixes.
    let mut prefix = [0u16; 4096];
    let mut last = [0u8; 4096];
    let mut length = [0u16; 4096];
    for i in 0..256 {
        last[i] = i as u8;
        length[i] = 1;
    }
    let mut next = FIRST;
    let mut width = 9u32;
    let mut previous: Option<u16> = None;
    let (mut acc, mut bits, mut at) = (0u32, 0u32, 0usize);
    loop {
        while bits < width {
            let Some(&b) = data.get(at) else {
                // Some writers omit the end code.
                return Ok(out);
            };
            acc = (acc << 8) | u32::from(b);
            bits += 8;
            at += 1;
        }
        let code = ((acc >> (bits - width)) & ((1 << width) - 1)) as u16;
        bits -= width;
        if code == END {
            return Ok(out);
        }
        if code == CLEAR {
            next = FIRST;
            width = 9;
            previous = None;
            continue;
        }
        let Some(prev) = previous else {
            if code > 255 {
                return Err(malformed("an LZW stream starts with a string code"));
            }
            out.push(code as u8);
            previous = Some(code);
            continue;
        };
        let start = out.len();
        if code < next {
            emit(code, &prefix, &last, &length, &mut out);
        } else if code == next {
            emit(prev, &prefix, &last, &length, &mut out);
            out.push(out[start]);
        } else {
            return Err(malformed("an LZW code past the table"));
        }
        if usize::from(next) < 4096 {
            prefix[next as usize] = prev;
            // The new string's last byte is the first of the one just
            // written.
            last[next as usize] = out[start];
            length[next as usize] = length[prev as usize].saturating_add(1);
            next += 1;
        }
        if u32::from(next) + 1 >= (1 << width) && width < MAX_BITS {
            width += 1;
        }
        previous = Some(code);
    }
}

/// Appends the string of `code`.
fn emit(
    code: u16,
    prefix: &[u16; 4096],
    last: &[u8; 4096],
    length: &[u16; 4096],
    out: &mut Vec<u8>,
) {
    let n = usize::from(length[code as usize]);
    let start = out.len();
    out.resize(start + n, 0);
    let mut c = code;
    for i in (0..n).rev() {
        out[start + i] = last[c as usize];
        c = prefix[c as usize];
    }
}

/// `data` encoded, for tests: the same codes a TIFF writer emits.
#[cfg(test)]
pub fn encode(data: &[u8]) -> Vec<u8> {
    use std::collections::HashMap;
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u64, 0u32);
    let mut put = |code: u16, width: u32, out: &mut Vec<u8>| {
        acc = (acc << width) | u64::from(code);
        bits += width;
        while bits >= 8 {
            out.push((acc >> (bits - 8)) as u8);
            bits -= 8;
        }
    };
    let mut table: HashMap<Vec<u8>, u16> = HashMap::new();
    let mut next = FIRST;
    let mut width = 9;
    put(CLEAR, width, &mut out);
    let mut w: Vec<u8> = Vec::new();
    for &b in data {
        let mut wb = w.clone();
        wb.push(b);
        if wb.len() == 1 || table.contains_key(&wb) {
            w = wb;
            continue;
        }
        let code = if w.len() == 1 {
            u16::from(w[0])
        } else {
            table[&w]
        };
        put(code, width, &mut out);
        table.insert(wb, next);
        next += 1;
        if next >= 4094 {
            put(CLEAR, width, &mut out);
            table.clear();
            next = FIRST;
            width = 9;
        } else if u32::from(next) >= (1 << width) && width < MAX_BITS {
            width += 1;
        }
        w = vec![b];
    }
    if !w.is_empty() {
        let code = if w.len() == 1 {
            u16::from(w[0])
        } else {
            table[&w]
        };
        put(code, width, &mut out);
        next += 1;
        if u32::from(next) >= (1 << width) && width < MAX_BITS {
            width += 1;
        }
    }
    // The end code, then zeros to the byte.
    put(END, width, &mut out);
    put(0, 7, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_every_width() {
        // Enough varied bytes to grow the table past 4096 and clear it.
        let mut data = Vec::new();
        let mut s = 7u32;
        for i in 0..60_000u32 {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
            data.push(if i % 7 == 0 {
                (s >> 24) as u8
            } else {
                (i % 13) as u8
            });
        }
        let enc = encode(&data);
        assert!(enc.len() < data.len());
        assert_eq!(decode(&enc, data.len()).unwrap(), data);
        assert_eq!(
            decode(&encode(b"TOBEORNOTTOBEORTOBEORNOT"), 0).unwrap(),
            b"TOBEORNOTTOBEORTOBEORNOT"
        );
        assert_eq!(
            decode(&encode(b"aaaaaaaaaaaaaaaa"), 0).unwrap(),
            b"aaaaaaaaaaaaaaaa"
        );
        assert_eq!(decode(&encode(b""), 0).unwrap(), b"");
    }

    #[test]
    fn a_known_stream_decodes() {
        // Clear, 'A', 'B', code 258 ("AB"), end: nine bits each.
        let codes = [256u16, 65, 66, 258, 257];
        let mut bytes = Vec::new();
        let (mut acc, mut bits) = (0u64, 0);
        for c in codes {
            acc = (acc << 9) | u64::from(c);
            bits += 9;
            while bits >= 8 {
                bytes.push((acc >> (bits - 8)) as u8);
                bits -= 8;
            }
        }
        bytes.push((acc << (8 - bits)) as u8);
        assert_eq!(decode(&bytes, 4).unwrap(), b"ABAB");
        assert!(decode(&[0x80, 0x5f, 0xff, 0xff], 0).is_err());
    }
}
