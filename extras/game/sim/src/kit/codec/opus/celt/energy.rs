//! Band energies: the coarse values predicted across time and frequency and
//! coded with a Laplace-like model, then the fine and final refinement bits.

use super::super::range::RangeDecoder;
use super::NB_EBANDS;
use super::tables::E_PROB_MODEL;

const PRED_COEF: [f32; 4] = [
    29440.0 / 32768.0,
    26112.0 / 32768.0,
    21248.0 / 32768.0,
    16384.0 / 32768.0,
];
const BETA_COEF: [f32; 4] = [
    30147.0 / 32768.0,
    22282.0 / 32768.0,
    12124.0 / 32768.0,
    6554.0 / 32768.0,
];
const BETA_INTRA: f32 = 4915.0 / 32768.0;
const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];
const MAX_FINE_BITS: i32 = 8;

const LAPLACE_MINP: u32 = 1;
const LAPLACE_NMIN: u32 = 16;

fn laplace_freq1(fs0: u32, decay: u32) -> u32 {
    let ft = 32768 - LAPLACE_MINP * (2 * LAPLACE_NMIN) - fs0;
    (ft * (16384 - decay)) >> 15
}

/// A value from the Laplace-like distribution with `fs` the chance of 0
/// and `decay` the ratio between neighbours, both out of 32768.
fn laplace_decode(dec: &mut RangeDecoder, mut fs: u32, decay: u32) -> i32 {
    let mut val = 0i32;
    let fm = dec.decode_bin(15);
    let mut fl = 0u32;
    if fm >= fs {
        val += 1;
        fl = fs;
        fs = laplace_freq1(fs, decay) + LAPLACE_MINP;
        while fs > LAPLACE_MINP && fm >= fl + 2 * fs {
            fs *= 2;
            fl += fs;
            fs = ((fs - 2 * LAPLACE_MINP) * decay) >> 15;
            fs += LAPLACE_MINP;
            val += 1;
        }
        if fs <= LAPLACE_MINP {
            let di = (fm - fl) >> 1;
            val += di as i32;
            fl += 2 * di * LAPLACE_MINP;
        }
        if fm < fl + fs {
            val = -val;
        } else {
            fl += fs;
        }
    }
    let fh = (fl + fs).min(32768);
    // A malformed frame can leave `fl` past `fm`; the update must still be a
    // valid interval.
    let fl = fl.min(fh.saturating_sub(1));
    dec.update(fl, fh, 32768);
    val
}

/// Decodes the coarse energies of `[start, end)` into `old` (two channels of
/// [`NB_EBANDS`]), predicting from the previous frame unless `intra`.
pub fn unquant_coarse(
    start: usize,
    end: usize,
    old: &mut [f32; 2 * NB_EBANDS],
    intra: bool,
    dec: &mut RangeDecoder,
    c: usize,
    lm: usize,
) {
    let model = &E_PROB_MODEL[(lm * 2 + usize::from(intra)) * 42..][..42];
    let mut prev = [0.0f32; 2];
    let (coef, beta) = if intra {
        (0.0, BETA_INTRA)
    } else {
        (PRED_COEF[lm], BETA_COEF[lm])
    };
    let budget = dec.storage() as i32 * 8;
    for i in start..end {
        for ch in 0..c {
            let tell = dec.tell();
            let qi = if budget - tell >= 15 {
                let pi = 2 * i.min(20);
                laplace_decode(
                    dec,
                    u32::from(model[pi]) << 7,
                    u32::from(model[pi + 1]) << 6,
                )
            } else if budget - tell >= 2 {
                let qi = dec.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
                (qi >> 1) ^ -(qi & 1)
            } else if budget - tell >= 1 {
                -i32::from(dec.bit_logp(1))
            } else {
                -1
            };
            let q = qi as f32;
            let e = &mut old[i + ch * NB_EBANDS];
            *e = e.max(-9.0);
            let tmp = coef * *e + prev[ch] + q;
            *e = tmp;
            prev[ch] = prev[ch] + q - beta * q;
        }
    }
}

/// Adds the fine energy bits.
pub fn unquant_fine(
    start: usize,
    end: usize,
    old: &mut [f32; 2 * NB_EBANDS],
    fine_quant: &[i32; NB_EBANDS],
    dec: &mut RangeDecoder,
    c: usize,
) {
    for i in start..end {
        let fq = fine_quant[i];
        if fq <= 0 {
            continue;
        }
        for ch in 0..c {
            let q2 = dec.bits(fq as u32);
            let offset = (q2 as f32 + 0.5) * (1 << (14 - fq)) as f32 * (1.0 / 16384.0) - 0.5;
            old[i + ch * NB_EBANDS] += offset;
        }
    }
}

/// Spends the bits left at the end of the frame on one more energy bit a
/// band, in priority order.
#[allow(clippy::too_many_arguments)]
pub fn unquant_finalise(
    start: usize,
    end: usize,
    old: &mut [f32; 2 * NB_EBANDS],
    fine_quant: &[i32; NB_EBANDS],
    fine_priority: &[i32; NB_EBANDS],
    mut bits_left: i32,
    dec: &mut RangeDecoder,
    c: usize,
) {
    for prio in 0..2 {
        let mut i = start;
        while i < end && bits_left >= c as i32 {
            if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
                i += 1;
                continue;
            }
            for ch in 0..c {
                let q2 = dec.bits(1);
                let offset =
                    (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
                old[i + ch * NB_EBANDS] += offset;
                bits_left -= 1;
            }
            i += 1;
        }
    }
}
