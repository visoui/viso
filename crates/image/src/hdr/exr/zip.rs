//! ZIP and ZIPS chunks — and the zlib streams inside PXR24 and DWA ones:
//! the bytes split into even and odd halves, each byte stored as the
//! difference from the one before, then deflated.

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};

use super::{Scratch, bad};
use crate::raster::AssetError;

/// Inflates the zlib stream `packed` into exactly `out.len()` bytes.
pub(super) fn inflate(
    packed: &[u8],
    out: &mut [u8],
    inflater: &mut Option<Box<DecompressorOxide>>,
) -> Result<(), AssetError> {
    let inflater = inflater.get_or_insert_with(Box::default);
    inflater.init();
    let flags = inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER
        | inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
    let (status, _, written) = decompress(inflater, packed, out, 0, flags);
    match status {
        TINFLStatus::Done if written == out.len() => Ok(()),
        TINFLStatus::Done => Err(bad("has a zlib stream shorter than its chunk")),
        TINFLStatus::HasMoreOutput => Err(bad("has a zlib stream longer than its chunk")),
        _ => Err(bad("has a broken zlib stream")),
    }
}

/// Undoes the byte predictor in place: each byte is the previous plus the
/// stored difference, biased by 128.
pub(super) fn unpredict(bytes: &mut [u8]) {
    let Some((&mut first, rest)) = bytes.split_first_mut() else {
        return;
    };
    let mut previous = first;
    for b in rest {
        previous = previous.wrapping_add(*b).wrapping_sub(128);
        *b = previous;
    }
}

/// Interleaves the first half of `split` (the even bytes) with the second
/// (the odd ones) into `out`, of the same length.
pub(super) fn interleave(split: &[u8], out: &mut [u8]) {
    let (even, odd) = split.split_at(split.len().div_ceil(2));
    let (pairs, last) = out.as_chunks_mut::<2>();
    for ((pair, &a), &b) in pairs.iter_mut().zip(even).zip(odd) {
        *pair = [a, b];
    }
    if let ([last], Some(&a)) = (last, even.last()) {
        *last = a;
    }
}

/// A ZIP or ZIPS chunk into `out`.
pub(super) fn decode(
    packed: &[u8],
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Result<(), AssetError> {
    let mut work = std::mem::take(&mut scratch.work);
    let split = Scratch::sized(&mut work, out.len());
    let done = inflate(packed, split, &mut scratch.inflater);
    if done.is_ok() {
        unpredict(split);
        interleave(split, out);
    }
    scratch.work = work;
    done
}

#[cfg(test)]
pub(super) mod encode {
    /// The inverse of [`super::interleave`] and [`super::unpredict`].
    pub(in crate::hdr::exr) fn predict_split(raw: &[u8]) -> Vec<u8> {
        let mut split: Vec<u8> = raw.iter().step_by(2).copied().collect();
        split.extend(raw.iter().skip(1).step_by(2));
        for i in (1..split.len()).rev() {
            split[i] = split[i].wrapping_sub(split[i - 1]).wrapping_add(128);
        }
        split
    }

    /// A ZIP chunk of `raw`.
    pub(in crate::hdr::exr) fn zip(raw: &[u8]) -> Vec<u8> {
        miniz_oxide::deflate::compress_to_vec_zlib(&predict_split(raw), 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_predictor_and_split_invert() {
        for n in [0usize, 1, 2, 3, 10, 101] {
            let raw: Vec<u8> = (0..n).map(|i| (i * 37 % 251) as u8).collect();
            let packed = encode::zip(&raw);
            let mut out = vec![0; n];
            decode(&packed, &mut out, &mut Scratch::default()).expect("decodes");
            assert_eq!(out, raw);
            if n > 0 {
                assert!(decode(&packed, &mut vec![0; n + 1], &mut Scratch::default()).is_err());
                assert!(decode(&packed, &mut vec![0; n - 1], &mut Scratch::default()).is_err());
            }
        }
    }
}
