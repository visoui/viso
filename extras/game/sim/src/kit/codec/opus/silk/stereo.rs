//! Stereo: the mid/side predictors read from the stream, and the
//! conversion of the decoded mid and side channels back to left and right.

use super::super::range::RangeDecoder;
use super::fixed::*;
use super::tables::{
    STEREO_ONLY_CODE_MID_ICDF, STEREO_PRED_JOINT_ICDF, STEREO_PRED_QUANT_Q13, UNIFORM3_ICDF,
    UNIFORM5_ICDF,
};

/// The stereo state carried between frames.
#[derive(Clone, Copy, Default)]
pub struct Stereo {
    pub pred_prev_q13: [i32; 2],
    pub s_mid: [i16; 2],
    pub s_side: [i16; 2],
}

/// The two predictors of a frame, Q13.
pub fn decode_pred(rd: &mut RangeDecoder) -> [i32; 2] {
    let n = rd.icdf(&STEREO_PRED_JOINT_ICDF, 8);
    let mut ix = [[0usize; 3]; 2];
    ix[0][2] = n / 5;
    ix[1][2] = n - 5 * ix[0][2];
    for row in ix.iter_mut() {
        row[0] = rd.icdf(&UNIFORM3_ICDF, 8);
        row[1] = rd.icdf(&UNIFORM5_ICDF, 8);
    }
    let mut pred = [0i32; 2];
    for n in 0..2 {
        let i = (ix[n][0] + 3 * ix[n][2]).min(14);
        let low = i32::from(STEREO_PRED_QUANT_Q13[i]);
        // A fifth of a quantization step, halved.
        let step = smulwb(i32::from(STEREO_PRED_QUANT_Q13[i + 1]) - low, 6554);
        pred[n] = smlabb(low, step, 2 * ix[n][1] as i32 + 1);
    }
    pred[0] -= pred[1];
    pred
}

/// Whether only the mid channel is coded.
pub fn decode_mid_only(rd: &mut RangeDecoder) -> bool {
    rd.icdf(&STEREO_ONLY_CODE_MID_ICDF, 8) != 0
}

/// Turns mid in `x1` and side in `x2` into left and right in place. Both
/// hold two samples of history and then `frame_length` new ones.
pub fn ms_to_lr(
    state: &mut Stereo,
    x1: &mut [i16],
    x2: &mut [i16],
    pred_q13: [i32; 2],
    fs_khz: usize,
    frame_length: usize,
) {
    x1[..2].copy_from_slice(&state.s_mid);
    x2[..2].copy_from_slice(&state.s_side);
    state
        .s_mid
        .copy_from_slice(&x1[frame_length..frame_length + 2]);
    state
        .s_side
        .copy_from_slice(&x2[frame_length..frame_length + 2]);

    let mut pred0 = state.pred_prev_q13[0];
    let mut pred1 = state.pred_prev_q13[1];
    let interp = (8 * fs_khz).min(frame_length);
    let denom_q16 = (1i32 << 16) / (8 * fs_khz as i32);
    let delta0 = rshift_round(smulbb(pred_q13[0] - state.pred_prev_q13[0], denom_q16), 16);
    let delta1 = rshift_round(smulbb(pred_q13[1] - state.pred_prev_q13[1], denom_q16), 16);
    let side = |x1: &[i16], x2: &[i16], n: usize, p0: i32, p1: i32| {
        let mut sum = lshift(
            i32::from(x1[n]) + i32::from(x1[n + 2]) + (i32::from(x1[n + 1]) << 1),
            9,
        );
        sum = smlawb(i32::from(x2[n + 1]) << 8, sum, p0);
        sum = smlawb(sum, i32::from(x1[n + 1]) << 11, p1);
        sat16(rshift_round(sum, 8)) as i16
    };
    for n in 0..interp {
        pred0 += delta0;
        pred1 += delta1;
        x2[n + 1] = side(x1, x2, n, pred0, pred1);
    }
    for n in interp..frame_length {
        x2[n + 1] = side(x1, x2, n, pred_q13[0], pred_q13[1]);
    }
    state.pred_prev_q13 = pred_q13.map(|p| i32::from(p as i16));
    for n in 0..frame_length {
        let m = i32::from(x1[n + 1]);
        let s = i32::from(x2[n + 1]);
        x1[n + 1] = sat16(m + s) as i16;
        x2[n + 1] = sat16(m - s) as i16;
    }
}
