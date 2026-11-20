//! ETC1S: Basis Universal's supercompressed ETC1 subset. Every 4×4 block is
//! an ETC1 block of one base color, one intensity table for both halves and
//! no flip — an endpoint — and 16 two-bit selectors; a file holds a codebook
//! of endpoints and one of selector sets, and an image names one of each per
//! block, Huffman-coded ([`Codebooks::decode`]). The blocks it gives are
//! valid ETC2 RGB blocks, and [`etc1s_to_rgba`] turns them into texels.
//!
//! Endpoints are stored as deltas from the one before, each channel's delta
//! coded by one of three codes chosen by the channel's last value; selector
//! sets raw or each row's byte XOR the row before. An image runs its blocks
//! row by row: an endpoint is the block's left, upper or upper-left
//! neighbour's, which a two-bit prediction per block names (coded a 2×2
//! group of blocks at a time, a group repeating the last one in runs), or a
//! coded step from the last block's. A selector set is a codebook entry or
//! one of the recently used ones, a small history each entry joins as it is
//! used and moves up in as it is reused; a run of blocks may repeat the
//! newest.
//!
//! An image with alpha has a second image of the same shape, its alpha in
//! the green of its blocks.
//!
//! Input is untrusted: every count is checked before it is allocated for,
//! every index against its codebook, and a stream that reads past its end is
//! refused. Nothing here panics on input.

mod huffman;
#[cfg(test)]
mod tests;

use huffman::{Bits, Huffman};

use super::etc::decode_etc2_rgb;

/// The endpoint prediction symbol that repeats the last group's.
const PREDICTION_REPEAT: u32 = 256;

/// The shortest run of repeated selector sets, and the run symbol whose
/// length follows it.
const RUN_MIN: u64 = 3;
const RUN_LONG: u32 = 63;

/// The last value of an endpoint channel under which the first and the
/// second delta code are used.
const LOW_CHANNEL: u32 = 9;
const MID_CHANNEL: u32 = 21;

/// What a selector of an ETC1S set is in ETC1's index bits.
const ETC1_INDEX: [u32; 4] = [3, 2, 0, 1];

/// A file's codebooks and the codes its images are decoded by.
#[derive(Clone)]
pub(crate) struct Codebooks {
    /// Each endpoint as the top half of an ETC1 word: the base color, the
    /// table for both halves, the differential bit.
    endpoints: Vec<u32>,
    /// Each selector set as the bottom half: index high bits, then low.
    selectors: Vec<u32>,
    prediction: Huffman,
    endpoint_delta: Huffman,
    selector: Huffman,
    selector_run: Huffman,
    history: usize,
}

impl std::fmt::Debug for Codebooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Codebooks")
            .field("endpoints", &self.endpoints.len())
            .field("selectors", &self.selectors.len())
            .field("history", &self.history)
            .finish()
    }
}

/// The recently used selector sets: a slot is written at a rover through the
/// back half, and a reused slot swaps with the one halfway to the front.
struct History {
    sets: Vec<u32>,
    rover: usize,
}

impl History {
    fn new(n: usize) -> Self {
        History {
            sets: vec![0; n],
            rover: n / 2,
        }
    }

    fn add(&mut self, set: u32) {
        self.sets[self.rover] = set;
        self.rover += 1;
        if self.rover == self.sets.len() {
            self.rover = self.sets.len() / 2;
        }
    }

    fn reuse(&mut self, i: usize) {
        self.sets.swap(i / 2, i);
    }
}

impl Codebooks {
    /// The codebooks of `endpoint_count` endpoints coded in `endpoints` and
    /// `selector_count` selector sets in `selectors` (each count 1 to
    /// 65535), with the codes an image is decoded by in `tables`. `None`
    /// where any is malformed.
    pub(crate) fn new(
        endpoint_count: usize,
        endpoints: &[u8],
        selector_count: usize,
        selectors: &[u8],
        tables: &[u8],
    ) -> Option<Codebooks> {
        let entries = 1..=usize::from(u16::MAX);
        if !entries.contains(&endpoint_count) || !entries.contains(&selector_count) {
            return None;
        }
        let mut bits = Bits::new(tables);
        let mut code = || Huffman::read(&mut bits).filter(|c| c.symbols() > 0);
        let (prediction, endpoint_delta) = (code()?, code()?);
        let (selector, selector_run) = (code()?, code()?);
        let history = bits.bits(13) as usize;
        if history == 0 || bits.overran() {
            return None;
        }
        Some(Codebooks {
            endpoints: decode_endpoints(endpoint_count, endpoints)?,
            selectors: decode_selectors(selector_count, selectors)?,
            prediction,
            endpoint_delta,
            selector,
            selector_run,
            history,
        })
    }

    /// The image coded in `data`, `blocks_x × blocks_y` blocks, as ETC1
    /// blocks row by row into `out` (8 bytes a block). `None` where the
    /// stream is malformed or names an entry past a codebook; `out` then
    /// holds what was decoded.
    pub(crate) fn decode(
        &self,
        blocks_x: usize,
        blocks_y: usize,
        data: &[u8],
        out: &mut [u8],
    ) -> Option<()> {
        let total = blocks_x.checked_mul(blocks_y)?;
        if out.len() != total.checked_mul(8)? {
            return None;
        }
        let mut bits = Bits::new(data);
        let mut history = History::new(self.history);
        let first_history = self.selectors.len() as u32;
        let run_symbol = first_history + self.history as u32;
        let mut run = 0u64;
        // For each of two block rows, each block's endpoint and, on the row
        // of a group's upper blocks, the group's lower predictions.
        let mut rows = [
            vec![(0usize, 0u32); blocks_x],
            vec![(0usize, 0u32); blocks_x],
        ];
        let (mut predictions, mut last_group, mut repeats) = (0u32, 0u32, 0u64);
        let mut last_endpoint = 0usize;
        let mut blocks = out.as_chunks_mut::<8>().0.iter_mut();
        for y in 0..blocks_y {
            let (row, above) = (y & 1, (y & 1) ^ 1);
            for x in 0..blocks_x {
                if x & 1 == 0 {
                    if y & 1 == 0 {
                        if repeats > 0 {
                            repeats -= 1;
                            predictions = last_group;
                        } else {
                            predictions = bits.symbol(&self.prediction)?;
                            if predictions == PREDICTION_REPEAT {
                                repeats = u64::from(bits.vlc(4)) + RUN_MIN - 1;
                                predictions = last_group;
                            } else {
                                last_group = predictions;
                            }
                        }
                        rows[above][x].1 = (predictions >> 4) & 0xff;
                    } else {
                        predictions = rows[row][x].1;
                    }
                }
                let endpoint = match predictions & 3 {
                    0 if x > 0 => last_endpoint,
                    1 if y > 0 => rows[above][x].0,
                    2 if x > 0 && y > 0 => rows[above][x - 1].0,
                    3 => {
                        let e = bits.symbol(&self.endpoint_delta)? as usize + last_endpoint;
                        if e >= self.endpoints.len() {
                            e - self.endpoints.len()
                        } else {
                            e
                        }
                    }
                    _ => return None,
                };
                predictions >>= 2;
                let top = *self.endpoints.get(endpoint)?;
                rows[row][x].0 = endpoint;
                last_endpoint = endpoint;
                let symbol = if run > 0 {
                    run -= 1;
                    first_history
                } else {
                    let symbol = bits.symbol(&self.selector)?;
                    if symbol == run_symbol {
                        let length = bits.symbol(&self.selector_run)?;
                        run = if length == RUN_LONG {
                            u64::from(bits.vlc(7)) + RUN_MIN
                        } else {
                            u64::from(length) + RUN_MIN
                        };
                        if run > total as u64 {
                            return None;
                        }
                        run -= 1;
                        first_history
                    } else {
                        symbol
                    }
                };
                let selector = if symbol >= first_history {
                    let i = (symbol - first_history) as usize;
                    let set = *history.sets.get(i)?;
                    if i != 0 {
                        history.reuse(i);
                    }
                    set as usize
                } else {
                    history.add(symbol);
                    symbol as usize
                };
                let bottom = *self.selectors.get(selector)?;
                let block = blocks.next()?;
                *block = (u64::from(top) << 32 | u64::from(bottom)).to_be_bytes();
            }
        }
        (!bits.overran()).then_some(())
    }
}

/// `count` endpoints coded in `data`: three delta codes for the channels,
/// one for the table, a bit marking every endpoint gray, then each
/// endpoint's table delta and channel deltas.
fn decode_endpoints(count: usize, data: &[u8]) -> Option<Vec<u32>> {
    let mut bits = Bits::new(data);
    let mut code = || Huffman::read(&mut bits).filter(|c| c.symbols() > 0);
    let channel = [code()?, code()?, code()?];
    let table = code()?;
    let gray = bits.bits(1) != 0;
    let channels = if gray { 1 } else { 3 };
    let mut last = [16u32; 3];
    let mut last_table = 0u32;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let t = (bits.symbol(&table)?.wrapping_add(last_table)) & 7;
        last_table = t;
        let mut c = [0u32; 3];
        for k in 0..channels {
            let code = if last[k] <= LOW_CHANNEL {
                &channel[0]
            } else if last[k] <= MID_CHANNEL {
                &channel[1]
            } else {
                &channel[2]
            };
            c[k] = (last[k].wrapping_add(bits.symbol(code)?)) & 31;
            last[k] = c[k];
        }
        if gray {
            c = [c[0]; 3];
        }
        out.push(c[0] << 27 | c[1] << 19 | c[2] << 11 | t << 5 | t << 2 | 2);
    }
    (!bits.overran()).then_some(out)
}

/// `count` selector sets coded in `data`: three flags (a global codebook
/// and a hybrid one, which this build does not read, and raw sets), then
/// each set's four row bytes — raw, or each the XOR of the set before's
/// under a code, the first set raw.
fn decode_selectors(count: usize, data: &[u8]) -> Option<Vec<u32>> {
    let mut bits = Bits::new(data);
    if bits.bits(1) != 0 || bits.bits(1) != 0 {
        return None;
    }
    let raw = bits.bits(1) != 0;
    let code = if raw {
        None
    } else {
        let code = Huffman::read(&mut bits)?;
        if count > 1 && code.symbols() == 0 {
            return None;
        }
        Some(code)
    };
    let mut rows = [0u8; 4];
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        for row in &mut rows {
            *row = match &code {
                Some(code) if i > 0 => (bits.symbol(code)? ^ u32::from(*row)) as u8,
                _ => bits.bits(8) as u8,
            };
        }
        out.push(selector_word(rows));
    }
    (!bits.overran()).then_some(out)
}

/// A selector set of four row bytes (two bits a texel, the left first) as
/// the bottom half of an ETC1 word, whose texels run down each column.
fn selector_word(rows: [u8; 4]) -> u32 {
    let (mut high, mut low) = (0u32, 0u32);
    for (y, row) in rows.iter().enumerate() {
        for x in 0..4 {
            let index = ETC1_INDEX[usize::from(row >> (2 * x) & 3)];
            let at = x * 4 + y;
            low |= (index & 1) << at;
            high |= (index >> 1) << at;
        }
    }
    high << 16 | low
}

/// A `width × height` image's ETC1 blocks, `color`, as RGBA8 row by row,
/// alpha from the green of `alpha`'s blocks where there are those, else
/// opaque. `None` where a slice is not the image's blocks.
pub(crate) fn etc1s_to_rgba(
    width: u32,
    height: u32,
    color: &[u8],
    alpha: Option<&[u8]>,
) -> Option<Vec<u8>> {
    let (w, h) = (width as usize, height as usize);
    let bx = w.div_ceil(4);
    let size = bx.checked_mul(h.div_ceil(4))?.checked_mul(8)?;
    if color.len() != size || alpha.is_some_and(|a| a.len() != size) {
        return None;
    }
    let mut out = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
    let color = color.as_chunks::<8>().0;
    let alpha = alpha.map(|a| a.as_chunks::<8>().0);
    for (i, block) in color.iter().enumerate() {
        let (x0, y0) = (i % bx * 4, i / bx * 4);
        let mut texels = decode_etc2_rgb(block);
        if let Some(alpha) = alpha {
            for (t, a) in texels.iter_mut().zip(decode_etc2_rgb(&alpha[i])) {
                t[3] = a[1];
            }
        }
        for ty in 0..4.min(h - y0) {
            let start = ((y0 + ty) * w + x0) * 4;
            let n = 4.min(w - x0);
            out[start..start + n * 4].copy_from_slice(texels[ty * 4..ty * 4 + n].as_flattened());
        }
    }
    Some(out)
}
