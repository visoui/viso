//! Concealment of a lost frame from the last good one — its pitch pulse
//! repeated with decaying gain plus shaped noise — the fade back into
//! decoded audio after a loss, and the comfort noise added while lost.

use super::fixed::*;
use super::frame::{
    Channel, Control, LTP_ORDER, MAX_FRAME_LENGTH, MAX_NB_SUBFR, MAX_SUB_FRAME_LENGTH,
    TYPE_NO_VOICE_ACTIVITY, TYPE_VOICED,
};
use super::lpc::{MAX_LPC_ORDER, bwexpander, lpc_analysis_filter, lpc_inverse_pred_gain, nlsf2a};

const HARM_ATT_Q15: [i32; 2] = [32440, 31130];
const RAND_ATTENUATE_V_Q15: [i32; 2] = [31130, 26214];
const RAND_ATTENUATE_UV_Q15: [i32; 2] = [32440, 29491];
const BWE_COEF_Q16: i32 = 64881;
const V_PITCH_GAIN_START_MIN_Q14: i32 = 11469;
const V_PITCH_GAIN_START_MAX_Q14: i32 = 15565;
const MAX_PITCH_LAG_MS: i32 = 18;
const RAND_BUF_SIZE: usize = 128;
const RAND_BUF_MASK: i32 = RAND_BUF_SIZE as i32 - 1;
const LOG2_INV_LPC_GAIN_HIGH_THRES: u32 = 3;
const LOG2_INV_LPC_GAIN_LOW_THRES: u32 = 8;
const PITCH_DRIFT_FAC_Q16: i32 = 655;

/// What concealment carries over from the last good frame.
#[derive(Clone)]
pub struct Plc {
    pitch_l_q8: i32,
    ltp_coef_q14: [i16; LTP_ORDER],
    prev_lpc_q12: [i16; MAX_LPC_ORDER],
    last_frame_lost: bool,
    rand_seed: i32,
    rand_scale_q14: i16,
    conc_energy: i32,
    conc_energy_shift: i32,
    prev_ltp_scale_q14: i16,
    prev_gain_q16: [i32; 2],
    fs_khz: usize,
    nb_subfr: usize,
    subfr_length: usize,
}

impl Plc {
    /// The reset state for frames of `frame_length` samples.
    pub fn new(frame_length: usize) -> Plc {
        let mut p = Plc {
            pitch_l_q8: 0,
            ltp_coef_q14: [0; LTP_ORDER],
            prev_lpc_q12: [0; MAX_LPC_ORDER],
            last_frame_lost: false,
            rand_seed: 0,
            rand_scale_q14: 0,
            conc_energy: 0,
            conc_energy_shift: 0,
            prev_ltp_scale_q14: 0,
            prev_gain_q16: [0; 2],
            fs_khz: 0,
            nb_subfr: 0,
            subfr_length: 0,
        };
        p.reset(frame_length);
        p
    }

    fn reset(&mut self, frame_length: usize) {
        self.pitch_l_q8 = (frame_length as i32) << 7;
        self.prev_gain_q16 = [1 << 16; 2];
        self.subfr_length = 20;
        self.nb_subfr = 2;
    }

    /// After a good frame, keeps what a concealment needs; after a lost
    /// one, writes the concealment into `frame`.
    pub fn run(ch: &mut Channel, ctrl: &mut Control, frame: &mut [i16], lost: bool) {
        if ch.fs_khz != ch.plc.fs_khz {
            ch.plc.reset(ch.frame_length);
            ch.plc.fs_khz = ch.fs_khz;
        }
        if lost {
            Self::conceal(ch, ctrl, frame);
            ch.loss_cnt += 1;
        } else {
            Self::update(ch, ctrl);
        }
    }

    fn update(ch: &mut Channel, ctrl: &Control) {
        let nb = ch.nb_subfr;
        ch.prev_signal_type = i32::from(ch.indices.signal_type);
        let plc = &mut ch.plc;
        let mut ltp_gain_q14 = 0i32;
        if i32::from(ch.indices.signal_type) == TYPE_VOICED {
            let mut j = 0usize;
            while (j * ch.subfr_length) < ctrl.pitch_l[nb - 1].max(0) as usize {
                if j == nb {
                    break;
                }
                let at = (nb - 1 - j) * LTP_ORDER;
                let temp: i32 = ctrl.ltp_coef_q14[at..at + LTP_ORDER]
                    .iter()
                    .map(|&c| i32::from(c))
                    .sum();
                if temp > ltp_gain_q14 {
                    ltp_gain_q14 = temp;
                    plc.ltp_coef_q14
                        .copy_from_slice(&ctrl.ltp_coef_q14[at..at + LTP_ORDER]);
                    plc.pitch_l_q8 = lshift(ctrl.pitch_l[nb - 1 - j], 8);
                }
                j += 1;
            }
            plc.ltp_coef_q14 = [0; LTP_ORDER];
            plc.ltp_coef_q14[LTP_ORDER / 2] = ltp_gain_q14 as i16;
            if ltp_gain_q14 < V_PITCH_GAIN_START_MIN_Q14 {
                let scale_q10 = div32(V_PITCH_GAIN_START_MIN_Q14 << 10, ltp_gain_q14.max(1));
                for c in plc.ltp_coef_q14.iter_mut() {
                    *c = (smulbb(i32::from(*c), scale_q10) >> 10) as i16;
                }
            } else if ltp_gain_q14 > V_PITCH_GAIN_START_MAX_Q14 {
                let scale_q14 = div32(V_PITCH_GAIN_START_MAX_Q14 << 14, ltp_gain_q14.max(1));
                for c in plc.ltp_coef_q14.iter_mut() {
                    *c = (smulbb(i32::from(*c), scale_q14) >> 14) as i16;
                }
            }
        } else {
            plc.pitch_l_q8 = lshift(smulbb(ch.fs_khz as i32, 18), 8);
            plc.ltp_coef_q14 = [0; LTP_ORDER];
        }
        let order = ch.lpc_order;
        plc.prev_lpc_q12[..order].copy_from_slice(&ctrl.pred_coef_q12[1][..order]);
        plc.prev_ltp_scale_q14 = ctrl.ltp_scale_q14 as i16;
        plc.prev_gain_q16 = [ctrl.gains_q16[nb - 2], ctrl.gains_q16[nb - 1]];
        plc.subfr_length = ch.subfr_length;
        plc.nb_subfr = nb;
    }

    fn conceal(ch: &mut Channel, ctrl: &mut Control, frame: &mut [i16]) {
        let order = ch.lpc_order;
        let ltp_mem = ch.ltp_mem_length;
        let prev_gain_q10 = [ch.plc.prev_gain_q16[0] >> 6, ch.plc.prev_gain_q16[1] >> 6];
        if ch.first_frame_after_reset {
            ch.plc.prev_lpc_q12 = [0; MAX_LPC_ORDER];
        }

        // The quieter of the last two subframes' excitation is the noise.
        let psub = ch.plc.subfr_length.min(MAX_SUB_FRAME_LENGTH);
        let pnb = ch.plc.nb_subfr.clamp(2, MAX_NB_SUBFR);
        let mut exc_buf = [0i16; 2 * MAX_SUB_FRAME_LENGTH];
        for k in 0..2 {
            for i in 0..psub {
                let e = ch.exc_q14[(i + (k + pnb - 2) * psub).min(MAX_FRAME_LENGTH - 1)];
                exc_buf[k * psub + i] = sat16(smulww(e, prev_gain_q10[k]) >> 8) as i16;
            }
        }
        let (energy1, shift1) = sum_sqr_shift(&exc_buf[..psub]);
        let (energy2, shift2) = sum_sqr_shift(&exc_buf[psub..2 * psub]);
        let rand_off = if (energy1 >> shift2) < (energy2 >> shift1) {
            ((pnb - 1) * psub).saturating_sub(RAND_BUF_SIZE)
        } else {
            (pnb * psub).saturating_sub(RAND_BUF_SIZE)
        }
        .min(MAX_FRAME_LENGTH - RAND_BUF_SIZE);

        let mut rand_scale_q14 = ch.plc.rand_scale_q14;
        let att = (ch.loss_cnt.clamp(0, 1)) as usize;
        let harm_gain_q15 = HARM_ATT_Q15[att];
        let mut rand_gain_q15 = if ch.prev_signal_type == TYPE_VOICED {
            RAND_ATTENUATE_V_Q15[att]
        } else {
            RAND_ATTENUATE_UV_Q15[att]
        };

        bwexpander(&mut ch.plc.prev_lpc_q12[..order], BWE_COEF_Q16);
        let a_q12 = ch.plc.prev_lpc_q12;

        if ch.loss_cnt == 0 {
            rand_scale_q14 = 1 << 14;
            if ch.prev_signal_type == TYPE_VOICED {
                for &b in &ch.plc.ltp_coef_q14 {
                    rand_scale_q14 = rand_scale_q14.wrapping_sub(b);
                }
                rand_scale_q14 = rand_scale_q14.max(3277);
                rand_scale_q14 = (smulbb(
                    i32::from(rand_scale_q14),
                    i32::from(ch.plc.prev_ltp_scale_q14),
                ) >> 14) as i16;
            } else {
                let inv_gain_q30 = lpc_inverse_pred_gain(&ch.plc.prev_lpc_q12[..order]);
                let mut down = ((1i32 << 30) >> LOG2_INV_LPC_GAIN_HIGH_THRES).min(inv_gain_q30);
                down = ((1i32 << 30) >> LOG2_INV_LPC_GAIN_LOW_THRES).max(down);
                down = lshift(down, LOG2_INV_LPC_GAIN_HIGH_THRES);
                rand_gain_q15 = smulwb(down, rand_gain_q15) >> 14;
            }
        }

        let mut rand_seed = ch.plc.rand_seed;
        let max_lag = (ltp_mem - order - LTP_ORDER / 2 - 1) as i32;
        let mut lag = rshift_round(ch.plc.pitch_l_q8, 8).clamp(1, max_lag) as usize;
        let mut s_ltp_buf_idx = ltp_mem;

        let mut s_ltp = [0i16; MAX_FRAME_LENGTH];
        let mut s_ltp_q14 = [0i32; 2 * MAX_FRAME_LENGTH];
        let idx = ltp_mem - lag - order - LTP_ORDER / 2;
        lpc_analysis_filter(
            &mut s_ltp[idx..ltp_mem],
            &ch.out_buf[idx..ltp_mem],
            &a_q12[..order],
        );
        let inv_gain_q30 = inverse32_varq(ch.plc.prev_gain_q16[1], 46).min(i32::MAX >> 1);
        for i in idx + order..ltp_mem {
            s_ltp_q14[i] = smulwb(inv_gain_q30, i32::from(s_ltp[i]));
        }

        let fs = ch.fs_khz as i32;
        for _ in 0..ch.nb_subfr {
            let first = s_ltp_buf_idx - lag + LTP_ORDER / 2;
            let b = ch.plc.ltp_coef_q14;
            for pred in first..first + ch.subfr_length {
                let mut ltp_pred_q12 = 2i32;
                for (j, &c) in b.iter().enumerate() {
                    ltp_pred_q12 = smlawb(ltp_pred_q12, s_ltp_q14[pred - j], i32::from(c));
                }
                rand_seed = rand(rand_seed);
                let r = ((rand_seed >> 25) & RAND_BUF_MASK) as usize;
                s_ltp_q14[s_ltp_buf_idx] = lshift(
                    smlawb(
                        ltp_pred_q12,
                        ch.exc_q14[rand_off + r],
                        i32::from(rand_scale_q14),
                    ),
                    2,
                );
                s_ltp_buf_idx += 1;
            }
            for c in ch.plc.ltp_coef_q14.iter_mut() {
                *c = (smulbb(harm_gain_q15, i32::from(*c)) >> 15) as i16;
            }
            rand_scale_q14 = (smulbb(i32::from(rand_scale_q14), rand_gain_q15) >> 15) as i16;
            ch.plc.pitch_l_q8 = smlawb(ch.plc.pitch_l_q8, ch.plc.pitch_l_q8, PITCH_DRIFT_FAC_Q16);
            ch.plc.pitch_l_q8 = ch
                .plc
                .pitch_l_q8
                .min(lshift(smulbb(MAX_PITCH_LAG_MS, fs), 8));
            lag = rshift_round(ch.plc.pitch_l_q8, 8).clamp(1, max_lag) as usize;
        }

        // The short-term synthesis runs in place over the long-term output.
        let base = ltp_mem - MAX_LPC_ORDER;
        s_ltp_q14[base..ltp_mem].copy_from_slice(&ch.s_lpc_q14_buf);
        for i in 0..ch.frame_length {
            let mut lpc_pred_q10 = (order >> 1) as i32;
            for j in 0..order {
                lpc_pred_q10 = smlawb(
                    lpc_pred_q10,
                    s_ltp_q14[base + MAX_LPC_ORDER + i - j - 1],
                    i32::from(a_q12[j]),
                );
            }
            let at = base + MAX_LPC_ORDER + i;
            s_ltp_q14[at] = s_ltp_q14[at].wrapping_add(lshift(lpc_pred_q10, 4));
            if let Some(f) = frame.get_mut(i) {
                *f = sat16(rshift_round(smulww(s_ltp_q14[at], prev_gain_q10[1]), 8)) as i16;
            }
        }
        let end = base + ch.frame_length;
        ch.s_lpc_q14_buf
            .copy_from_slice(&s_ltp_q14[end..end + MAX_LPC_ORDER]);

        ch.plc.rand_seed = rand_seed;
        ch.plc.rand_scale_q14 = rand_scale_q14;
        ctrl.pitch_l = [lag as i32; MAX_NB_SUBFR];
    }

    /// Fades a good frame after a loss up from the concealment's energy.
    pub fn glue_frames(ch: &mut Channel, frame: &mut [i16]) {
        let plc = &mut ch.plc;
        if ch.loss_cnt != 0 {
            (plc.conc_energy, plc.conc_energy_shift) = sum_sqr_shift(frame);
            plc.last_frame_lost = true;
            return;
        }
        if plc.last_frame_lost {
            let (mut energy, energy_shift) = sum_sqr_shift(frame);
            if energy_shift > plc.conc_energy_shift {
                plc.conc_energy >>= energy_shift - plc.conc_energy_shift;
            } else if energy_shift < plc.conc_energy_shift {
                energy >>= plc.conc_energy_shift - energy_shift;
            }
            if energy > plc.conc_energy {
                let lz = clz32(plc.conc_energy) - 1;
                plc.conc_energy = lshift(plc.conc_energy, lz.max(0) as u32);
                energy >>= (24 - lz).max(0);
                let frac_q24 = div32(plc.conc_energy, energy.max(1));
                let mut gain_q16 = lshift(sqrt_approx(frac_q24), 4);
                let mut slope_q16 = div32((1 << 16) - gain_q16, frame.len().max(1) as i32);
                slope_q16 = lshift(slope_q16, 2);
                for f in frame.iter_mut() {
                    *f = smulwb(gain_q16, i32::from(*f)) as i16;
                    gain_q16 = gain_q16.wrapping_add(slope_q16);
                    if gain_q16 > 1 << 16 {
                        break;
                    }
                }
            }
        }
        plc.last_frame_lost = false;
    }
}

/// The comfort noise estimate: a smoothed spectrum and gain from inactive
/// frames.
#[derive(Clone)]
pub struct Cng {
    exc_buf_q14: [i32; MAX_FRAME_LENGTH],
    smth_nlsf_q15: [i16; MAX_LPC_ORDER],
    synth_state: [i32; MAX_LPC_ORDER],
    smth_gain_q16: i32,
    rand_seed: i32,
    fs_khz: usize,
}

impl Cng {
    pub fn new() -> Cng {
        Cng {
            exc_buf_q14: [0; MAX_FRAME_LENGTH],
            smth_nlsf_q15: [0; MAX_LPC_ORDER],
            synth_state: [0; MAX_LPC_ORDER],
            smth_gain_q16: 0,
            rand_seed: 3_176_576,
            fs_khz: 0,
        }
    }

    fn reset(&mut self, order: usize) {
        let step = i32::from(i16::MAX) / (order as i32 + 1);
        let mut acc = 0i32;
        for s in self.smth_nlsf_q15.iter_mut().take(order) {
            acc += step;
            *s = acc as i16;
        }
        self.smth_gain_q16 = 0;
        self.rand_seed = 3_176_576;
    }

    /// Updates the estimate from an inactive good frame, and adds the noise
    /// to a concealed one.
    pub fn run(ch: &mut Channel, ctrl: &Control, frame: &mut [i16]) {
        let order = ch.lpc_order;
        if ch.fs_khz != ch.cng.fs_khz {
            ch.cng.reset(order);
            ch.cng.fs_khz = ch.fs_khz;
        }
        let cng = &mut ch.cng;
        if ch.loss_cnt == 0 && ch.prev_signal_type == TYPE_NO_VOICE_ACTIVITY {
            for i in 0..order {
                let d = i32::from(ch.prev_nlsf_q15[i]) - i32::from(cng.smth_nlsf_q15[i]);
                cng.smth_nlsf_q15[i] = (i32::from(cng.smth_nlsf_q15[i]) + smulwb(d, 16348)) as i16;
            }
            let mut max_gain = 0i32;
            let mut subfr = 0usize;
            for (i, &g) in ctrl.gains_q16.iter().enumerate().take(ch.nb_subfr) {
                if g > max_gain {
                    max_gain = g;
                    subfr = i;
                }
            }
            let sl = ch.subfr_length;
            cng.exc_buf_q14.copy_within(0..(ch.nb_subfr - 1) * sl, sl);
            cng.exc_buf_q14[..sl].copy_from_slice(&ch.exc_q14[subfr * sl..(subfr + 1) * sl]);
            for &g in &ctrl.gains_q16[..ch.nb_subfr] {
                cng.smth_gain_q16 = cng
                    .smth_gain_q16
                    .wrapping_add(smulwb(g.wrapping_sub(cng.smth_gain_q16), 4634));
            }
        }
        if ch.loss_cnt != 0 {
            let length = frame.len().min(MAX_FRAME_LENGTH);
            let mut sig = [0i32; MAX_FRAME_LENGTH + MAX_LPC_ORDER];
            let mut mask = 255usize;
            while mask > length {
                mask >>= 1;
            }
            let mut seed = cng.rand_seed;
            for i in 0..length {
                seed = rand(seed);
                let idx = ((seed >> 24) as usize) & mask;
                sig[MAX_LPC_ORDER + i] =
                    sat16(smulww(cng.exc_buf_q14[idx], cng.smth_gain_q16 >> 4)) as i16 as i32;
            }
            cng.rand_seed = seed;
            let mut a_q12 = [0i16; MAX_LPC_ORDER];
            nlsf2a(&mut a_q12[..order], &cng.smth_nlsf_q15[..order]);
            sig[..MAX_LPC_ORDER].copy_from_slice(&cng.synth_state);
            for i in 0..length {
                let mut sum_q6 = (order >> 1) as i32;
                for j in 0..order {
                    sum_q6 = smlawb(sum_q6, sig[MAX_LPC_ORDER + i - 1 - j], i32::from(a_q12[j]));
                }
                sig[MAX_LPC_ORDER + i] = sig[MAX_LPC_ORDER + i].wrapping_add(lshift(sum_q6, 4));
                frame[i] = sat16(i32::from(frame[i]) + rshift_round(sum_q6, 6)) as i16;
            }
            cng.synth_state
                .copy_from_slice(&sig[length..length + MAX_LPC_ORDER]);
        } else {
            cng.synth_state[..order].fill(0);
        }
    }
}
