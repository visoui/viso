//! Line spectral frequencies to prediction filters: the two-stage NLSF
//! codebooks, their stabilization, the conversion to LPC coefficients and the
//! stability test that bandwidth-expands an unstable filter.

use super::fixed::*;
use super::tables::*;

pub const MAX_LPC_ORDER: usize = 16;
/// Amplitude range of a second-stage NLSF residual before its extension.
pub const NLSF_QUANT_MAX_AMPLITUDE: i32 = 4;

/// A two-stage NLSF codebook.
pub struct NlsfCodebook {
    pub n_vectors: usize,
    pub order: usize,
    pub quant_step_q16: i32,
    pub cb1_q8: &'static [u8],
    pub cb1_icdf: &'static [u8],
    pub pred_q8: &'static [u8],
    pub ec_sel: &'static [u8],
    pub ec_icdf: &'static [u8],
    pub delta_min_q15: &'static [i16],
}

/// The codebook of narrow and medium band, order 10.
pub static NLSF_CB_NB_MB: NlsfCodebook = NlsfCodebook {
    n_vectors: 32,
    order: 10,
    quant_step_q16: 11796,
    cb1_q8: &NLSF_CB1_NB_MB_Q8,
    cb1_icdf: &NLSF_CB1_ICDF_NB_MB,
    pred_q8: &NLSF_PRED_NB_MB_Q8,
    ec_sel: &NLSF_CB2_SELECT_NB_MB,
    ec_icdf: &NLSF_CB2_ICDF_NB_MB,
    delta_min_q15: &NLSF_DELTA_MIN_NB_MB_Q15,
};

/// The codebook of wideband, order 16.
pub static NLSF_CB_WB: NlsfCodebook = NlsfCodebook {
    n_vectors: 32,
    order: 16,
    quant_step_q16: 9830,
    cb1_q8: &NLSF_CB1_WB_Q8,
    cb1_icdf: &NLSF_CB1_ICDF_WB,
    pred_q8: &NLSF_PRED_WB_Q8,
    ec_sel: &NLSF_CB2_SELECT_WB,
    ec_icdf: &NLSF_CB2_ICDF_WB,
    delta_min_q15: &NLSF_DELTA_MIN_WB_Q15,
};

/// The entropy table offsets and residual predictors of first-stage vector
/// `cb1_index`.
pub fn nlsf_unpack(
    ec_ix: &mut [i16; MAX_LPC_ORDER],
    pred_q8: &mut [u8; MAX_LPC_ORDER],
    cb: &NlsfCodebook,
    cb1_index: usize,
) {
    let order = cb.order;
    let sel = &cb.ec_sel[(cb1_index * order / 2).min(cb.ec_sel.len() - order / 2)..];
    for i in (0..order).step_by(2) {
        let entry = i32::from(sel[i / 2]);
        ec_ix[i] = (((entry >> 1) & 7) * (2 * NLSF_QUANT_MAX_AMPLITUDE + 1)) as i16;
        pred_q8[i] = cb.pred_q8[i + (entry & 1) as usize * (order - 1)];
        ec_ix[i + 1] = (((entry >> 5) & 7) * (2 * NLSF_QUANT_MAX_AMPLITUDE + 1)) as i16;
        pred_q8[i + 1] = cb.pred_q8[i + ((entry >> 4) & 1) as usize * (order - 1) + 1];
    }
}

/// Laroia's weights of an NLSF vector.
fn laroia_weights(w: &mut [i16; MAX_LPC_ORDER], nlsf: &[i16; MAX_LPC_ORDER], d: usize) {
    let inv = |x: i32| (1i32 << 17) / x.max(1);
    let mut tmp1 = inv(i32::from(nlsf[0]));
    let mut tmp2 = inv(i32::from(nlsf[1]) - i32::from(nlsf[0]));
    w[0] = (tmp1 + tmp2).min(i32::from(i16::MAX)) as i16;
    let mut k = 1;
    while k < d - 1 {
        tmp1 = inv(i32::from(nlsf[k + 1]) - i32::from(nlsf[k]));
        w[k] = (tmp1 + tmp2).min(i32::from(i16::MAX)) as i16;
        tmp2 = inv(i32::from(nlsf[k + 2]) - i32::from(nlsf[k + 1]));
        w[k + 1] = (tmp1 + tmp2).min(i32::from(i16::MAX)) as i16;
        k += 2;
    }
    tmp1 = inv((1 << 15) - i32::from(nlsf[d - 1]));
    w[d - 1] = (tmp1 + tmp2).min(i32::from(i16::MAX)) as i16;
}

/// The quantized NLSF vector of a frame's codebook path `indices`: the
/// first-stage index, then one residual index per coefficient.
pub fn nlsf_decode(nlsf: &mut [i16; MAX_LPC_ORDER], indices: &[i8], cb: &NlsfCodebook) {
    let order = cb.order;
    let cb1 = (indices[0].max(0) as usize).min(cb.n_vectors - 1);
    let element = &cb.cb1_q8[cb1 * order..cb1 * order + order];
    for i in 0..order {
        nlsf[i] = (i32::from(element[i]) << 7) as i16;
    }
    let mut ec_ix = [0i16; MAX_LPC_ORDER];
    let mut pred_q8 = [0u8; MAX_LPC_ORDER];
    nlsf_unpack(&mut ec_ix, &mut pred_q8, cb, cb1);

    // The residuals, predicted backwards from the last coefficient.
    let mut res_q10 = [0i16; MAX_LPC_ORDER];
    let mut out_q10: i32 = 0;
    for i in (0..order).rev() {
        let pred = smulbb(out_q10, i32::from(pred_q8[i])) >> 8;
        out_q10 = i32::from(indices[i + 1]) << 10;
        if out_q10 > 0 {
            out_q10 -= 102;
        } else if out_q10 < 0 {
            out_q10 += 102;
        }
        out_q10 = smlawb(pred, out_q10, cb.quant_step_q16);
        res_q10[i] = out_q10 as i16;
    }

    let mut w = [0i16; MAX_LPC_ORDER];
    laroia_weights(&mut w, nlsf, order);
    for i in 0..order {
        let w_q9 = sqrt_approx(i32::from(w[i]) << 16);
        let tmp = i32::from(nlsf[i]) + div32(i32::from(res_q10[i]) << 14, w_q9);
        nlsf[i] = tmp.clamp(0, 32767) as i16;
    }
    nlsf_stabilize(&mut nlsf[..order], cb.delta_min_q15);
}

/// Moves the NLSFs apart and away from the ends until each pair is at
/// least its minimum spacing apart, leaving them sorted.
pub fn nlsf_stabilize(nlsf: &mut [i16], delta_min: &[i16]) {
    let l = nlsf.len();
    let dm = |i: usize| i32::from(delta_min[i]);
    for _ in 0..20 {
        let mut min_diff = i32::from(nlsf[0]) - dm(0);
        let mut at = 0usize;
        for i in 1..l {
            let diff = i32::from(nlsf[i]) - (i32::from(nlsf[i - 1]) + dm(i));
            if diff < min_diff {
                min_diff = diff;
                at = i;
            }
        }
        let diff = (1 << 15) - (i32::from(nlsf[l - 1]) + dm(l));
        if diff < min_diff {
            min_diff = diff;
            at = l;
        }
        if min_diff >= 0 {
            return;
        }
        if at == 0 {
            nlsf[0] = delta_min[0];
        } else if at == l {
            nlsf[l - 1] = ((1 << 15) - dm(l)) as i16;
        } else {
            let mut min_center = 0i32;
            for k in 0..at {
                min_center += dm(k);
            }
            min_center += dm(at) >> 1;
            let mut max_center = 1i32 << 15;
            for k in (at + 1..=l).rev() {
                max_center -= dm(k);
            }
            max_center -= dm(at) >> 1;
            let center = limit(
                rshift_round(i32::from(nlsf[at - 1]) + i32::from(nlsf[at]), 1),
                min_center,
                max_center,
            ) as i16;
            nlsf[at - 1] = (i32::from(center) - (dm(at) >> 1)) as i16;
            nlsf[at] = (i32::from(nlsf[at - 1]) + dm(at)) as i16;
        }
    }
    // The fallback: sort, then push apart from the bottom and the top.
    for i in 1..l {
        let value = nlsf[i];
        let mut j = i;
        while j > 0 && value < nlsf[j - 1] {
            nlsf[j] = nlsf[j - 1];
            j -= 1;
        }
        nlsf[j] = value;
    }
    nlsf[0] = nlsf[0].max(delta_min[0]);
    for i in 1..l {
        let floor = sat16(i32::from(nlsf[i - 1]) + dm(i));
        nlsf[i] = i32::from(nlsf[i]).max(floor) as i16;
    }
    nlsf[l - 1] = i32::from(nlsf[l - 1]).min((1 << 15) - dm(l)) as i16;
    for i in (0..l - 1).rev() {
        nlsf[i] = i32::from(nlsf[i]).min(i32::from(nlsf[i + 1]) - dm(i + 1)) as i16;
    }
}

/// Bandwidth expansion of a Q12 filter by `chirp_q16`.
pub fn bwexpander(ar: &mut [i16], mut chirp_q16: i32) {
    let d = ar.len();
    let chirp_minus_one = chirp_q16 - 65536;
    for a in ar.iter_mut().take(d - 1) {
        *a = rshift_round(chirp_q16.wrapping_mul(i32::from(*a)), 16) as i16;
        chirp_q16 += rshift_round(chirp_q16.wrapping_mul(chirp_minus_one), 16);
    }
    ar[d - 1] = rshift_round(chirp_q16.wrapping_mul(i32::from(ar[d - 1])), 16) as i16;
}

/// Bandwidth expansion of a 32-bit filter by `chirp_q16`.
fn bwexpander_32(ar: &mut [i32], mut chirp_q16: i32) {
    let d = ar.len();
    let chirp_minus_one = chirp_q16 - 65536;
    for a in ar.iter_mut().take(d - 1) {
        *a = smulww(chirp_q16, *a);
        chirp_q16 += rshift_round(chirp_q16.wrapping_mul(chirp_minus_one), 16);
    }
    ar[d - 1] = smulww(chirp_q16, ar[d - 1]);
}

const QA_INV: u32 = 24;
const A_LIMIT: i32 = 16_773_022; // 0.99975 in Q24

fn mul32_frac_q(a: i32, b: i32, q: u32) -> i32 {
    rshift_round64(i64::from(a) * i64::from(b), q) as i32
}

fn inverse_pred_gain_qa(a_qa: &mut [[i32; MAX_LPC_ORDER]; 2], order: usize) -> i32 {
    let mut new = order & 1;
    let mut inv_gain_q30: i32 = 1 << 30;
    for k in (1..order).rev() {
        let ak = a_qa[new][k];
        if !(-A_LIMIT..=A_LIMIT).contains(&ak) {
            return 0;
        }
        let rc_q31 = -lshift(ak, 31 - QA_INV);
        let rc_mult1_q30 = (1i32 << 30) - smmul(rc_q31, rc_q31);
        let mult2q = 32 - clz32(rc_mult1_q30.wrapping_abs());
        let rc_mult2 = inverse32_varq(rc_mult1_q30, mult2q + 30);
        inv_gain_q30 = lshift(smmul(inv_gain_q30, rc_mult1_q30), 2);
        let old = new;
        new = k & 1;
        for n in 0..k {
            let tmp = sub_sat32(a_qa[old][n], mul32_frac_q(a_qa[old][k - n - 1], rc_q31, 31));
            let tmp64 = rshift_round64(i64::from(tmp) * i64::from(rc_mult2), mult2q as u32);
            if tmp64 > i64::from(i32::MAX) || tmp64 < i64::from(i32::MIN) {
                return 0;
            }
            a_qa[new][n] = tmp64 as i32;
        }
    }
    let a0 = a_qa[new][0];
    if !(-A_LIMIT..=A_LIMIT).contains(&a0) {
        return 0;
    }
    let rc_q31 = -lshift(a0, 31 - QA_INV);
    let rc_mult1_q30 = (1i32 << 30) - smmul(rc_q31, rc_q31);
    lshift(smmul(inv_gain_q30, rc_mult1_q30), 2)
}

/// The inverse prediction gain of a Q12 filter in Q30, 0 if it is unstable.
pub fn lpc_inverse_pred_gain(a_q12: &[i16]) -> i32 {
    let order = a_q12.len();
    let mut a_qa = [[0i32; MAX_LPC_ORDER]; 2];
    let mut dc_resp = 0i32;
    for k in 0..order {
        dc_resp += i32::from(a_q12[k]);
        a_qa[order & 1][k] = i32::from(a_q12[k]) << (QA_INV - 12);
    }
    if dc_resp >= 4096 {
        return 0;
    }
    inverse_pred_gain_qa(&mut a_qa, order)
}

const QA: u32 = 16;

fn nlsf2a_find_poly(out: &mut [i32], c_lsf: &[i32], dd: usize) {
    out[0] = 1 << QA;
    out[1] = -c_lsf[0];
    for k in 1..dd {
        let ftmp = c_lsf[2 * k];
        out[k + 1] = lshift(out[k - 1], 1)
            .wrapping_sub(rshift_round64(i64::from(ftmp) * i64::from(out[k]), QA) as i32);
        for n in (2..=k).rev() {
            out[n] = out[n].wrapping_add(
                out[n - 2].wrapping_sub(
                    rshift_round64(i64::from(ftmp) * i64::from(out[n - 1]), QA) as i32,
                ),
            );
        }
        out[1] = out[1].wrapping_sub(ftmp);
    }
}

/// The Q12 prediction filter of an order 10 or 16 NLSF vector.
pub fn nlsf2a(a_q12: &mut [i16], nlsf: &[i16]) {
    const ORDERING16: [usize; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];
    const ORDERING10: [usize; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
    let d = nlsf.len();
    let ordering: &[usize] = if d == 16 { &ORDERING16 } else { &ORDERING10 };
    let mut cos_lsf_qa = [0i32; MAX_LPC_ORDER];
    for k in 0..d {
        let n = i32::from(nlsf[k]).max(0);
        let f_int = (n >> 8).min(127);
        let f_frac = n - (f_int << 8);
        let cos_val = i32::from(LSF_COS_TAB_Q12[f_int as usize]);
        let delta = i32::from(LSF_COS_TAB_Q12[f_int as usize + 1]) - cos_val;
        cos_lsf_qa[ordering[k]] = rshift_round((cos_val << 8) + delta * f_frac, 20 - QA);
    }
    let dd = d / 2;
    let mut p = [0i32; MAX_LPC_ORDER / 2 + 1];
    let mut q = [0i32; MAX_LPC_ORDER / 2 + 1];
    // The even polynomial takes the even-indexed cosines, the odd one the
    // odd-indexed.
    nlsf2a_find_poly(&mut p, &cos_lsf_qa[0..], dd);
    nlsf2a_find_poly(&mut q, &cos_lsf_qa[1..], dd);

    let mut a32 = [0i32; MAX_LPC_ORDER];
    for k in 0..dd {
        let ptmp = p[k + 1].wrapping_add(p[k]);
        let qtmp = q[k + 1].wrapping_sub(q[k]);
        a32[k] = qtmp.wrapping_neg().wrapping_sub(ptmp);
        a32[d - k - 1] = qtmp.wrapping_sub(ptmp);
    }
    let a32 = &mut a32[..d];

    let mut i = 0;
    while i < 10 {
        let mut maxabs = 0i32;
        let mut idx = 0usize;
        for (k, &a) in a32.iter().enumerate() {
            let absval = a.wrapping_abs();
            if absval > maxabs {
                maxabs = absval;
                idx = k;
            }
        }
        maxabs = rshift_round(maxabs, QA + 1 - 12);
        if maxabs > i32::from(i16::MAX) {
            maxabs = maxabs.min(163_838);
            let sc_q16 = 65470
                - div32(
                    lshift(maxabs - i32::from(i16::MAX), 14),
                    (maxabs.wrapping_mul(idx as i32 + 1)) >> 2,
                );
            bwexpander_32(a32, sc_q16);
        } else {
            break;
        }
        i += 1;
    }
    if i == 10 {
        for k in 0..d {
            a_q12[k] = sat16(rshift_round(a32[k], QA + 1 - 12)) as i16;
            a32[k] = i32::from(a_q12[k]) << (QA + 1 - 12);
        }
    } else {
        for k in 0..d {
            a_q12[k] = rshift_round(a32[k], QA + 1 - 12) as i16;
        }
    }
    for i in 0..16 {
        if lpc_inverse_pred_gain(&a_q12[..d]) < 107_374 {
            bwexpander_32(a32, 65536 - (2 << i));
            for k in 0..d {
                a_q12[k] = rshift_round(a32[k], QA + 1 - 12) as i16;
            }
        } else {
            break;
        }
    }
}

/// The residual of `input` through the Q12 whitening filter `b`, the first
/// `b.len()` outputs zero.
pub fn lpc_analysis_filter(out: &mut [i16], input: &[i16], b: &[i16]) {
    let d = b.len();
    let len = out.len().min(input.len());
    for ix in d..len {
        let mut acc: i32 = 0;
        for j in 0..d {
            acc = acc.wrapping_add(i32::from(input[ix - 1 - j]) * i32::from(b[j]));
        }
        acc = lshift(i32::from(input[ix]), 12).wrapping_sub(acc);
        out[ix] = sat16(rshift_round(acc, 12)) as i16;
    }
    for o in out.iter_mut().take(d.min(len)) {
        *o = 0;
    }
}
