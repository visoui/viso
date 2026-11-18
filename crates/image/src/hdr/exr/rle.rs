//! RLE chunks: the bytes split and predicted as ZIP's are, then run-length
//! coded — a negative count byte `-n` before `n` literal bytes, any other
//! count `n` before one byte repeated `n + 1` times.

use super::{Scratch, bad, zip};
use crate::raster::AssetError;

/// The run-length code `packed` into exactly `out.len()` bytes.
pub(super) fn expand(packed: &[u8], out: &mut [u8]) -> Result<(), AssetError> {
    let mut i = 0;
    let mut o = 0;
    while i < packed.len() {
        let count = packed[i] as i8;
        i += 1;
        if count < 0 {
            let n = usize::from(count.unsigned_abs());
            let (Some(from), Some(to)) = (packed.get(i..i + n), out.get_mut(o..o + n)) else {
                return Err(bad("has a run-length literal past its chunk"));
            };
            to.copy_from_slice(from);
            i += n;
            o += n;
        } else {
            let n = count as usize + 1;
            let (Some(&value), Some(to)) = (packed.get(i), out.get_mut(o..o + n)) else {
                return Err(bad("has a run past its chunk"));
            };
            to.fill(value);
            i += 1;
            o += n;
        }
    }
    if o != out.len() {
        return Err(bad("has a run-length chunk shorter than it should be"));
    }
    Ok(())
}

/// An RLE chunk into `out`.
pub(super) fn decode(
    packed: &[u8],
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    let mut work = std::mem::take(&mut scratch.work);
    let split = Scratch::sized(&mut work, out.len());
    let done = expand(packed, split);
    if done.is_ok() {
        zip::unpredict(split);
        zip::interleave(split, out);
    }
    scratch.work = work;
    done
}

#[cfg(test)]
pub(super) mod encode {
    /// `bytes` run-length coded.
    pub(in crate::hdr::exr) fn runs(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let run = bytes[i..]
                .iter()
                .take(128)
                .take_while(|&&b| b == bytes[i])
                .count();
            if run >= 3 {
                out.push((run - 1) as u8);
                out.push(bytes[i]);
                i += run;
            } else {
                let mut n = 0;
                while i + n < bytes.len()
                    && n < 127
                    && !(i + n + 2 < bytes.len()
                        && bytes[i + n] == bytes[i + n + 1]
                        && bytes[i + n] == bytes[i + n + 2])
                {
                    n += 1;
                }
                out.push((-(n as i8)) as u8);
                out.extend_from_slice(&bytes[i..i + n]);
                i += n;
            }
        }
        out
    }

    /// An RLE chunk of `raw`.
    pub(in crate::hdr::exr) fn rle(raw: &[u8]) -> Vec<u8> {
        runs(&super::zip::encode::predict_split(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_and_literals_expand() {
        let raw: Vec<u8> = (0..1000)
            .map(|i| if i % 100 < 60 { 5 } else { (i * 7) as u8 })
            .collect();
        let packed = encode::rle(&raw);
        let mut out = vec![0; raw.len()];
        decode(&packed, &mut out, &mut Scratch::default()).expect("decodes");
        assert_eq!(out, raw);
        for end in 0..packed.len() {
            assert!(decode(&packed[..end], &mut out, &mut Scratch::default()).is_err());
        }
        assert!(expand(&[0x7f, 1], &mut [0; 10]).is_err());
        assert!(expand(&[0x80], &mut [0; 128]).is_err());
    }
}
