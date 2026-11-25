//! Stream filters: what a stream's bytes are decoded through before they are
//! read. Flate, LZW, ASCII hex and base-85 and run lengths decode here, with
//! the PNG and TIFF predictors; image codecs (DCT, JPX) stop the chain and
//! hand their encoded bytes on to the image decoder.

use super::syntax::{Dict, Object};

/// A stream's bytes past its decodable filters, and the image codec left,
/// if one stopped the chain.
pub struct Decoded {
    pub bytes: Vec<u8>,
    pub codec: Option<Codec>,
}

/// An image codec a filter chain ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    Dct,
    Jpx,
    Ccitt,
    Jbig2,
}

/// The filters of `dict` (`Filter`, `DecodeParms`), as names with their
/// parameters; an inline image's abbreviations read as the full names.
fn chain(dict: &Dict) -> Vec<(&str, Option<&Dict>)> {
    let filter = dict.get("Filter").or_else(|| dict.get("F"));
    let parms = dict.get("DecodeParms").or_else(|| dict.get("DP"));
    let names: Vec<&str> = match filter {
        Some(Object::Name(n)) => vec![n.as_str()],
        Some(Object::Array(a)) => a.iter().filter_map(Object::as_name).collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let p = match parms {
                Some(Object::Dict(d)) if i == 0 => Some(d),
                Some(Object::Array(a)) => a.get(i).and_then(|o| match o {
                    Object::Dict(d) => Some(d),
                    _ => None,
                }),
                _ => None,
            };
            (name, p)
        })
        .collect()
}

/// Decode `data` through `dict`'s filters. A filter that fails keeps what it
/// decoded before failing: a truncated stream shows what it has.
pub fn decode(data: &[u8], dict: &Dict) -> Decoded {
    let mut bytes = data.to_vec();
    for (name, parms) in chain(dict) {
        let codec = match name {
            "DCTDecode" | "DCT" => Some(Codec::Dct),
            "JPXDecode" => Some(Codec::Jpx),
            "CCITTFaxDecode" | "CCF" => Some(Codec::Ccitt),
            "JBIG2Decode" => Some(Codec::Jbig2),
            _ => None,
        };
        if codec.is_some() {
            return Decoded { bytes, codec };
        }
        bytes = match name {
            "FlateDecode" | "Fl" => predict(inflate(&bytes), parms),
            "LZWDecode" | "LZW" => {
                let early = parms.and_then(|p| p.int("EarlyChange")).unwrap_or(1) != 0;
                predict(lzw(&bytes, early), parms)
            }
            "ASCIIHexDecode" | "AHx" => ascii_hex(&bytes),
            "ASCII85Decode" | "A85" => ascii85(&bytes),
            "RunLengthDecode" | "RL" => run_length(&bytes),
            "Crypt" => bytes,
            _ => return Decoded { bytes, codec: None },
        };
    }
    Decoded { bytes, codec: None }
}

/// Zlib, or raw deflate where the header is missing or wrong; what decodes
/// before an error.
fn inflate(data: &[u8]) -> Vec<u8> {
    use miniz_oxide::inflate::{decompress_to_vec, decompress_to_vec_zlib};
    match decompress_to_vec_zlib(data) {
        Ok(out) => out,
        Err(e) if !e.output.is_empty() => e.output,
        Err(_) => match decompress_to_vec(data) {
            Ok(out) => out,
            Err(e) => e.output,
        },
    }
}

/// Undo a predictor: TIFF's (2) or PNG's (10 and up, each row its own).
fn predict(data: Vec<u8>, parms: Option<&Dict>) -> Vec<u8> {
    let Some(p) = parms else { return data };
    let predictor = p.int("Predictor").unwrap_or(1);
    if predictor < 2 {
        return data;
    }
    let colors = p.int("Colors").unwrap_or(1).clamp(1, 32) as usize;
    let bits = p.int("BitsPerComponent").unwrap_or(8).clamp(1, 16) as usize;
    let columns = p.int("Columns").unwrap_or(1).max(1) as usize;
    let bpp = (colors * bits).div_ceil(8);
    let row = (colors * bits * columns).div_ceil(8);
    if row == 0 {
        return data;
    }
    if predictor == 2 {
        let mut out = data;
        if bits == 8 {
            for line in out.chunks_mut(row) {
                for i in bpp..line.len() {
                    line[i] = line[i].wrapping_add(line[i - bpp]);
                }
            }
        } else if bits == 16 {
            for line in out.chunks_mut(row) {
                let mut i = bpp;
                while i + 1 < line.len() {
                    let prev = u16::from_be_bytes([line[i - bpp], line[i - bpp + 1]]);
                    let cur = u16::from_be_bytes([line[i], line[i + 1]]);
                    let v = cur.wrapping_add(prev).to_be_bytes();
                    line[i] = v[0];
                    line[i + 1] = v[1];
                    i += 2;
                }
            }
        }
        return out;
    }
    let mut out = Vec::with_capacity(data.len() / (row + 1) * row);
    let mut prev = vec![0u8; row];
    let mut cur = vec![0u8; row];
    for line in data.chunks(row + 1) {
        let (kind, src) = (line[0], &line[1..]);
        cur[..src.len()].copy_from_slice(src);
        cur[src.len()..].fill(0);
        for i in 0..row {
            let left = if i >= bpp { cur[i - bpp] } else { 0 };
            let up = prev[i];
            let corner = if i >= bpp { prev[i - bpp] } else { 0 };
            cur[i] = match kind {
                1 => cur[i].wrapping_add(left),
                2 => cur[i].wrapping_add(up),
                3 => cur[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => cur[i].wrapping_add(paeth(left, up, corner)),
                _ => cur[i],
            };
        }
        out.extend_from_slice(&cur[..src.len()]);
        std::mem::swap(&mut prev, &mut cur);
    }
    out
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = i16::from(a) + i16::from(b) - i16::from(c);
    let (pa, pb, pc) = (
        (p - i16::from(a)).abs(),
        (p - i16::from(b)).abs(),
        (p - i16::from(c)).abs(),
    );
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn lzw(data: &[u8], early: bool) -> Vec<u8> {
    const CLEAR: usize = 256;
    const EOD: usize = 257;
    let mut out = Vec::new();
    // Each code as where its bytes start in `out` and how many.
    let mut table: Vec<(usize, usize)> = Vec::with_capacity(4096);
    let reset = |table: &mut Vec<(usize, usize)>| {
        table.clear();
        table.extend((0..258).map(|i| (i, 1)));
    };
    reset(&mut table);
    // The single-byte codes point into this.
    let singles: Vec<u8> = (0..=255u8).collect();
    let mut width = 9;
    let mut bitbuf: u32 = 0;
    let mut bits = 0;
    let mut prev: Option<(usize, usize)> = None;
    let mut iter = data.iter();
    loop {
        while bits < width {
            let Some(&b) = iter.next() else {
                return out;
            };
            bitbuf = bitbuf << 8 | u32::from(b);
            bits += 8;
        }
        let code = ((bitbuf >> (bits - width)) & ((1 << width) - 1)) as usize;
        bits -= width;
        if code == CLEAR {
            reset(&mut table);
            width = 9;
            prev = None;
            continue;
        }
        if code == EOD {
            return out;
        }
        let start = out.len();
        let entry = if code < 256 {
            out.push(singles[code]);
            (start, 1)
        } else if code < table.len() && code >= 258 {
            let (at, len) = table[code];
            out.extend_from_within(at..at + len);
            (start, len)
        } else if code == table.len() {
            // The code being defined: the previous string and its first byte.
            let Some((at, len)) = prev else { return out };
            out.extend_from_within(at..at + len);
            out.push(out[at]);
            (start, len + 1)
        } else {
            return out;
        };
        if let Some((at, len)) = prev
            && table.len() < 4096
        {
            // The previous string and this one's first byte: contiguous in
            // `out` when they follow each other, which they always do.
            debug_assert_eq!(at + len, start);
            table.push((at, len + 1));
        }
        prev = Some(entry);
        let limit = table.len() + usize::from(early);
        width = match limit {
            0..512 => 9,
            512..1024 => 10,
            1024..2048 => 11,
            _ => 12,
        };
    }
}

fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut high = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        if let Some(v) = super::syntax::hex(b) {
            match high.take() {
                Some(h) => out.push(h << 4 | v),
                None => high = Some(v),
            }
        }
    }
    if let Some(h) = high {
        out.push(h << 4);
    }
    out
}

fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 4 / 5);
    let mut group = [0u8; 5];
    let mut n = 0;
    let mut i = 0;
    let data = data.strip_prefix(b"<~").unwrap_or(data);
    while i < data.len() {
        let b = data[i];
        i += 1;
        match b {
            b'~' => break,
            b'z' if n == 0 => out.extend_from_slice(&[0; 4]),
            b'!'..=b'u' => {
                group[n] = b - b'!';
                n += 1;
                if n == 5 {
                    let v = group
                        .iter()
                        .fold(0u32, |v, &d| v.wrapping_mul(85).wrapping_add(u32::from(d)));
                    out.extend_from_slice(&v.to_be_bytes());
                    n = 0;
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group
            .iter()
            .fold(0u32, |v, &d| v.wrapping_mul(85).wrapping_add(u32::from(d)));
        out.extend_from_slice(&v.to_be_bytes()[..n - 1]);
    }
    out
}

fn run_length(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let len = data[i];
        i += 1;
        match len {
            128 => break,
            0..=127 => {
                let n = usize::from(len) + 1;
                let end = (i + n).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            _ => {
                if let Some(&b) = data.get(i) {
                    out.extend(std::iter::repeat_n(b, 257 - usize::from(len)));
                }
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read::syntax::{Name, Object};

    fn dict(filter: &str) -> Dict {
        Dict(vec![(
            Name("Filter".into()),
            Object::Name(Name(filter.into())),
        )])
    }

    #[test]
    fn flate_round_trips() {
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(b"hello hello hello", 6);
        assert_eq!(
            decode(&packed, &dict("FlateDecode")).bytes,
            b"hello hello hello"
        );
    }

    #[test]
    fn ascii_filters_decode() {
        assert_eq!(
            decode(b"48656c6c6f>", &dict("ASCIIHexDecode")).bytes,
            b"Hello"
        );
        assert_eq!(decode(b"87cURDZ~>", &dict("ASCII85Decode")).bytes, b"Hello");
        assert_eq!(decode(b"z~>", &dict("ASCII85Decode")).bytes, [0; 4]);
    }

    #[test]
    fn run_length_decodes() {
        assert_eq!(
            decode(
                &[2, b'a', b'b', b'c', 254, b'x', 128],
                &dict("RunLengthDecode")
            )
            .bytes,
            b"abcxxx"
        );
    }

    #[test]
    fn lzw_decodes_the_spec_example() {
        // The example of the PDF reference: 45 45 45 45 45 65 45 45 45 66.
        let packed = [0x80, 0x0b, 0x60, 0x50, 0x22, 0x0c, 0x0c, 0x85, 0x01];
        assert_eq!(
            decode(&packed, &dict("LZWDecode")).bytes,
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
    }

    #[test]
    fn png_up_predictor_undoes() {
        let rows = [2u8, 1, 2, 2, 1, 1];
        let parms = Dict(vec![
            (Name("Predictor".into()), Object::Int(12)),
            (Name("Columns".into()), Object::Int(2)),
        ]);
        assert_eq!(predict(rows.to_vec(), Some(&parms)), [1, 2, 2, 3]);
    }
}
