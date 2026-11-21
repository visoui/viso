//! One channel's SILK frame: its side information and excitation read from
//! the range decoder, the parameters dequantized from them, and the
//! long-term and short-term synthesis filters run over the excitation.

use super::super::range::RangeDecoder;
use super::fixed::*;
use super::lpc::{
    MAX_LPC_ORDER, NLSF_CB_NB_MB, NLSF_CB_WB, NLSF_QUANT_MAX_AMPLITUDE, NlsfCodebook, bwexpander,
    lpc_analysis_filter, nlsf_decode, nlsf_unpack, nlsf2a,
};
use super::plc::{Cng, Plc};
use super::resampler::Resampler;
use super::tables::*;

pub const MAX_NB_SUBFR: usize = 4;
pub const MAX_FRAME_LENGTH: usize = 320;
pub const MAX_SUB_FRAME_LENGTH: usize = 80;
pub const LTP_ORDER: usize = 5;
pub const TYPE_NO_VOICE_ACTIVITY: i32 = 0;
pub const TYPE_VOICED: i32 = 2;
const SHELL_FRAME: usize = 16;
const MAX_PULSES: usize = 16;
const N_RATE_LEVELS: usize = 10;

/// How a frame's parameters lean on the frame before it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CondCoding {
    Independently,
    IndependentlyNoLtpScaling,
    Conditionally,
}

/// The quantization indices of a frame's side information.
#[derive(Clone, Copy, Default)]
pub struct SideInfo {
    pub gains_indices: [i8; MAX_NB_SUBFR],
    pub ltp_index: [i8; MAX_NB_SUBFR],
    pub nlsf_indices: [i8; MAX_LPC_ORDER + 1],
    pub lag_index: i16,
    pub contour_index: i8,
    pub signal_type: i8,
    pub quant_offset_type: i8,
    pub nlsf_interp_coef_q2: i8,
    pub per_index: i8,
    pub ltp_scale_index: i8,
    pub seed: i8,
}

/// A frame's dequantized parameters.
#[derive(Clone, Copy, Default)]
pub struct Control {
    pub pitch_l: [i32; MAX_NB_SUBFR],
    pub gains_q16: [i32; MAX_NB_SUBFR],
    pub pred_coef_q12: [[i16; MAX_LPC_ORDER]; 2],
    pub ltp_coef_q14: [i16; LTP_ORDER * MAX_NB_SUBFR],
    pub ltp_scale_q14: i32,
}

/// One channel's decoder state.
#[derive(Clone)]
pub struct Channel {
    pub prev_gain_q16: i32,
    pub exc_q14: [i32; MAX_FRAME_LENGTH],
    pub s_lpc_q14_buf: [i32; MAX_LPC_ORDER],
    pub out_buf: [i16; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
    pub lag_prev: i32,
    pub last_gain_index: i8,
    pub fs_khz: usize,
    pub fs_api_hz: i32,
    pub nb_subfr: usize,
    pub frame_length: usize,
    pub subfr_length: usize,
    pub ltp_mem_length: usize,
    pub lpc_order: usize,
    pub prev_nlsf_q15: [i16; MAX_LPC_ORDER],
    pub first_frame_after_reset: bool,
    pitch_lag_low_bits_icdf: &'static [u8],
    pitch_contour_icdf: &'static [u8],
    pub n_frames_decoded: usize,
    pub n_frames_per_packet: usize,
    ec_prev_signal_type: i32,
    ec_prev_lag_index: i16,
    pub vad_flags: [bool; 3],
    pub lbrr_flag: bool,
    pub lbrr_flags: [bool; 3],
    pub resampler: Resampler,
    nlsf_cb: &'static NlsfCodebook,
    pub indices: SideInfo,
    pub cng: Cng,
    pub loss_cnt: i32,
    pub prev_signal_type: i32,
    pub plc: Plc,
}

impl Channel {
    /// A channel in its reset state.
    pub fn new() -> Channel {
        Channel {
            prev_gain_q16: 65536,
            exc_q14: [0; MAX_FRAME_LENGTH],
            s_lpc_q14_buf: [0; MAX_LPC_ORDER],
            out_buf: [0; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
            lag_prev: 0,
            last_gain_index: 0,
            fs_khz: 0,
            fs_api_hz: 0,
            nb_subfr: 0,
            frame_length: 0,
            subfr_length: 0,
            ltp_mem_length: 0,
            lpc_order: 0,
            prev_nlsf_q15: [0; MAX_LPC_ORDER],
            first_frame_after_reset: true,
            pitch_lag_low_bits_icdf: &UNIFORM8_ICDF,
            pitch_contour_icdf: &PITCH_CONTOUR_ICDF,
            n_frames_decoded: 0,
            n_frames_per_packet: 0,
            ec_prev_signal_type: 0,
            ec_prev_lag_index: 0,
            vad_flags: [false; 3],
            lbrr_flag: false,
            lbrr_flags: [false; 3],
            resampler: Resampler::new(16000),
            nlsf_cb: &NLSF_CB_NB_MB,
            indices: SideInfo::default(),
            cng: Cng::new(),
            loss_cnt: 0,
            prev_signal_type: 0,
            plc: Plc::new(0),
        }
    }

    /// Back to the reset state.
    pub fn reset(&mut self) {
        *self = Channel::new();
    }

    /// Sets the internal rate and frame size, resetting what depends on them.
    pub fn set_fs(&mut self, fs_khz: usize, fs_api_hz: i32) {
        self.subfr_length = 5 * fs_khz;
        let frame_length = self.nb_subfr * self.subfr_length;
        if self.fs_khz != fs_khz || self.fs_api_hz != fs_api_hz {
            self.resampler = Resampler::new(fs_khz as i32 * 1000);
            self.fs_api_hz = fs_api_hz;
        }
        if self.fs_khz != fs_khz || frame_length != self.frame_length {
            self.pitch_contour_icdf = match (fs_khz == 8, self.nb_subfr == MAX_NB_SUBFR) {
                (true, true) => &PITCH_CONTOUR_NB_ICDF,
                (true, false) => &PITCH_CONTOUR_10_MS_NB_ICDF,
                (false, true) => &PITCH_CONTOUR_ICDF,
                (false, false) => &PITCH_CONTOUR_10_MS_ICDF,
            };
            if self.fs_khz != fs_khz {
                self.ltp_mem_length = 20 * fs_khz;
                if fs_khz == 16 {
                    self.lpc_order = 16;
                    self.nlsf_cb = &NLSF_CB_WB;
                } else {
                    self.lpc_order = 10;
                    self.nlsf_cb = &NLSF_CB_NB_MB;
                }
                self.pitch_lag_low_bits_icdf = match fs_khz {
                    16 => &UNIFORM8_ICDF,
                    12 => &UNIFORM6_ICDF,
                    _ => &UNIFORM4_ICDF,
                };
                self.first_frame_after_reset = true;
                self.lag_prev = 100;
                self.last_gain_index = 10;
                self.prev_signal_type = TYPE_NO_VOICE_ACTIVITY;
                self.out_buf.fill(0);
                self.s_lpc_q14_buf.fill(0);
            }
            self.fs_khz = fs_khz;
            self.frame_length = frame_length;
        }
    }

    /// Reads a frame's side information.
    pub fn decode_indices(
        &mut self,
        rd: &mut RangeDecoder,
        frame_index: usize,
        decode_lbrr: bool,
        cond: CondCoding,
    ) {
        let ix = if decode_lbrr || self.vad_flags.get(frame_index).copied().unwrap_or(false) {
            rd.icdf(&TYPE_OFFSET_VAD_ICDF, 8) + 2
        } else {
            rd.icdf(&TYPE_OFFSET_NO_VAD_ICDF, 8)
        };
        let ind = &mut self.indices;
        ind.signal_type = (ix >> 1) as i8;
        ind.quant_offset_type = (ix & 1) as i8;

        if cond == CondCoding::Conditionally {
            ind.gains_indices[0] = rd.icdf(&DELTA_GAIN_ICDF, 8) as i8;
        } else {
            let hi = rd.icdf(&GAIN_ICDF[ind.signal_type as usize], 8) as i8;
            ind.gains_indices[0] = (hi << 3) + rd.icdf(&UNIFORM8_ICDF, 8) as i8;
        }
        for g in &mut ind.gains_indices[1..self.nb_subfr] {
            *g = rd.icdf(&DELTA_GAIN_ICDF, 8) as i8;
        }

        let cb = self.nlsf_cb;
        let vectors = &cb.cb1_icdf[(ind.signal_type as usize >> 1) * cb.n_vectors..];
        ind.nlsf_indices[0] = rd.icdf(vectors, 8) as i8;
        let mut ec_ix = [0i16; MAX_LPC_ORDER];
        let mut pred_q8 = [0u8; MAX_LPC_ORDER];
        nlsf_unpack(&mut ec_ix, &mut pred_q8, cb, ind.nlsf_indices[0] as usize);
        for i in 0..cb.order {
            let mut ix = rd.icdf(&cb.ec_icdf[ec_ix[i] as usize..], 8) as i32;
            if ix == 0 {
                ix -= rd.icdf(&NLSF_EXT_ICDF, 8) as i32;
            } else if ix == 2 * NLSF_QUANT_MAX_AMPLITUDE {
                ix += rd.icdf(&NLSF_EXT_ICDF, 8) as i32;
            }
            ind.nlsf_indices[i + 1] = (ix - NLSF_QUANT_MAX_AMPLITUDE) as i8;
        }
        ind.nlsf_interp_coef_q2 = if self.nb_subfr == MAX_NB_SUBFR {
            rd.icdf(&NLSF_INTERPOLATION_FACTOR_ICDF, 8) as i8
        } else {
            4
        };

        if i32::from(ind.signal_type) == TYPE_VOICED {
            let mut absolute = true;
            if cond == CondCoding::Conditionally && self.ec_prev_signal_type == TYPE_VOICED {
                let delta = rd.icdf(&PITCH_DELTA_ICDF, 8) as i16;
                if delta > 0 {
                    ind.lag_index = self.ec_prev_lag_index.wrapping_add(delta - 9);
                    absolute = false;
                }
            }
            if absolute {
                ind.lag_index = (rd.icdf(&PITCH_LAG_ICDF, 8) * (self.fs_khz >> 1)) as i16;
                ind.lag_index += rd.icdf(self.pitch_lag_low_bits_icdf, 8) as i16;
            }
            self.ec_prev_lag_index = ind.lag_index;
            ind.contour_index = rd.icdf(self.pitch_contour_icdf, 8) as i8;
            ind.per_index = rd.icdf(&LTP_PER_INDEX_ICDF, 8) as i8;
            let gains: &[u8] = match ind.per_index {
                0 => &LTP_GAIN_ICDF_0,
                1 => &LTP_GAIN_ICDF_1,
                _ => &LTP_GAIN_ICDF_2,
            };
            for l in &mut ind.ltp_index[..self.nb_subfr] {
                *l = rd.icdf(gains, 8) as i8;
            }
            ind.ltp_scale_index = if cond == CondCoding::Independently {
                rd.icdf(&LTP_SCALE_ICDF, 8) as i8
            } else {
                0
            };
        }
        self.ec_prev_signal_type = i32::from(ind.signal_type);
        ind.seed = rd.icdf(&UNIFORM4_ICDF, 8) as i8;
    }

    /// Turns the side information into the frame's gains, filters and lags.
    fn decode_parameters(&mut self, ctrl: &mut Control, cond: CondCoding) {
        // Gains.
        let mut prev = i32::from(self.last_gain_index);
        for k in 0..self.nb_subfr {
            let ind = i32::from(self.indices.gains_indices[k]);
            if k == 0 && cond != CondCoding::Conditionally {
                prev = ind.max(prev - 16);
            } else {
                let ind_tmp = ind - 4;
                let threshold = 2 * 36 - 64 + prev;
                if ind_tmp > threshold {
                    prev += (ind_tmp << 1) - threshold;
                } else {
                    prev += ind_tmp;
                }
            }
            prev = prev.clamp(0, 63);
            // The 64 levels span 2 to 88 dB, from 16 in log2 Q7.
            ctrl.gains_q16[k] = log2lin((smulwb(1_907_825, prev) + 2090).min(3967));
        }
        self.last_gain_index = prev as i8;

        // Prediction filters.
        let order = self.lpc_order;
        let mut nlsf = [0i16; MAX_LPC_ORDER];
        nlsf_decode(&mut nlsf, &self.indices.nlsf_indices, self.nlsf_cb);
        nlsf2a(&mut ctrl.pred_coef_q12[1][..order], &nlsf[..order]);
        if self.first_frame_after_reset {
            self.indices.nlsf_interp_coef_q2 = 4;
        }
        if self.indices.nlsf_interp_coef_q2 < 4 {
            let mut nlsf0 = [0i16; MAX_LPC_ORDER];
            let c = i32::from(self.indices.nlsf_interp_coef_q2);
            for i in 0..order {
                let p = i32::from(self.prev_nlsf_q15[i]);
                nlsf0[i] = (p + ((c * (i32::from(nlsf[i]) - p)) >> 2)) as i16;
            }
            nlsf2a(&mut ctrl.pred_coef_q12[0][..order], &nlsf0[..order]);
        } else {
            ctrl.pred_coef_q12[0] = ctrl.pred_coef_q12[1];
        }
        self.prev_nlsf_q15[..order].copy_from_slice(&nlsf[..order]);
        if self.loss_cnt != 0 {
            bwexpander(&mut ctrl.pred_coef_q12[0][..order], 63570);
            bwexpander(&mut ctrl.pred_coef_q12[1][..order], 63570);
        }

        if i32::from(self.indices.signal_type) == TYPE_VOICED {
            self.decode_pitch(ctrl);
            let per = self.indices.per_index;
            for k in 0..self.nb_subfr {
                let ix = self.indices.ltp_index[k].max(0) as usize;
                let row: &[i8; 5] = match per {
                    0 => &LTP_GAIN_VQ_0[ix.min(7)],
                    1 => &LTP_GAIN_VQ_1[ix.min(15)],
                    _ => &LTP_GAIN_VQ_2[ix.min(31)],
                };
                for i in 0..LTP_ORDER {
                    ctrl.ltp_coef_q14[k * LTP_ORDER + i] = (i16::from(row[i])) << 7;
                }
            }
            let ix = (self.indices.ltp_scale_index.max(0) as usize).min(2);
            ctrl.ltp_scale_q14 = i32::from(LTP_SCALES_Q14[ix]);
        } else {
            ctrl.pitch_l = [0; MAX_NB_SUBFR];
            ctrl.ltp_coef_q14 = [0; LTP_ORDER * MAX_NB_SUBFR];
            self.indices.per_index = 0;
            ctrl.ltp_scale_q14 = 0;
        }
    }

    /// The pitch lag of each subframe from the lag and contour indices.
    fn decode_pitch(&self, ctrl: &mut Control) {
        let fs = self.fs_khz as i32;
        let contour = self.indices.contour_index.max(0) as usize;
        let min_lag = 2 * fs;
        let max_lag = 18 * fs;
        let lag = min_lag + i32::from(self.indices.lag_index);
        for k in 0..self.nb_subfr {
            let delta = match (fs == 8, self.nb_subfr == MAX_NB_SUBFR) {
                (true, true) => CB_LAGS_STAGE2[k][contour.min(10)],
                (true, false) => CB_LAGS_STAGE2_10_MS[k][contour.min(2)],
                (false, true) => CB_LAGS_STAGE3[k][contour.min(33)],
                (false, false) => CB_LAGS_STAGE3_10_MS[k][contour.min(11)],
            };
            ctrl.pitch_l[k] = limit(lag + i32::from(delta), min_lag, max_lag);
        }
    }

    /// Runs the excitation through the long-term and short-term synthesis
    /// filters into `xq`.
    fn decode_core(&mut self, ctrl: &mut Control, xq: &mut [i16], pulses: &[i32]) {
        let ind = self.indices;
        let offset_q10 = i32::from(
            QUANTIZATION_OFFSETS_Q10[(ind.signal_type as usize >> 1).min(1)]
                [ind.quant_offset_type as usize & 1],
        );
        let nlsf_interpolation = ind.nlsf_interp_coef_q2 < 4;
        let order = self.lpc_order;

        let mut seed = i32::from(ind.seed);
        for i in 0..self.frame_length {
            seed = rand(seed);
            let mut e = lshift(pulses[i], 14);
            if e > 0 {
                e -= 80 << 4;
            } else if e < 0 {
                e += 80 << 4;
            }
            e += offset_q10 << 4;
            if seed < 0 {
                e = -e;
            }
            self.exc_q14[i] = e;
            seed = seed.wrapping_add(pulses[i]);
        }

        let mut s_lpc = [0i32; MAX_SUB_FRAME_LENGTH + MAX_LPC_ORDER];
        s_lpc[..MAX_LPC_ORDER].copy_from_slice(&self.s_lpc_q14_buf);
        let mut s_ltp = [0i16; MAX_FRAME_LENGTH];
        let mut s_ltp_q15 = [0i32; 2 * MAX_FRAME_LENGTH];
        let mut res_q14 = [0i32; MAX_SUB_FRAME_LENGTH];
        let mut s_ltp_buf_idx = self.ltp_mem_length;
        let subfr = self.subfr_length;
        let mut lag = 0usize;

        for k in 0..self.nb_subfr {
            let a_q12 = ctrl.pred_coef_q12[k >> 1];
            let mut b_q14 = [0i16; LTP_ORDER];
            b_q14.copy_from_slice(&ctrl.ltp_coef_q14[k * LTP_ORDER..(k + 1) * LTP_ORDER]);
            let mut signal_type = i32::from(ind.signal_type);
            let gain_q10 = ctrl.gains_q16[k] >> 6;
            let mut inv_gain_q31 = inverse32_varq(ctrl.gains_q16[k], 47);

            let gain_adj_q16 = if ctrl.gains_q16[k] != self.prev_gain_q16 {
                let adj = div32_varq(self.prev_gain_q16, ctrl.gains_q16[k], 16);
                for s in s_lpc.iter_mut().take(MAX_LPC_ORDER) {
                    *s = smulww(adj, *s);
                }
                adj
            } else {
                1 << 16
            };
            self.prev_gain_q16 = ctrl.gains_q16[k];

            // A voiced concealment does not end abruptly in an unvoiced frame.
            if self.loss_cnt != 0
                && self.prev_signal_type == TYPE_VOICED
                && i32::from(ind.signal_type) != TYPE_VOICED
                && k < MAX_NB_SUBFR / 2
            {
                b_q14 = [0, 0, 4096, 0, 0];
                ctrl.ltp_coef_q14[k * LTP_ORDER..(k + 1) * LTP_ORDER].copy_from_slice(&b_q14);
                signal_type = TYPE_VOICED;
                ctrl.pitch_l[k] = self.lag_prev;
            }

            if signal_type == TYPE_VOICED {
                // The lag never reaches past the filter state, even in a
                // malformed stream.
                let max_lag = self.ltp_mem_length - order - LTP_ORDER / 2 - 1;
                lag = (ctrl.pitch_l[k].max(1) as usize).min(max_lag);
                if k == 0 || (k == 2 && nlsf_interpolation) {
                    let start = self.ltp_mem_length - lag - order - LTP_ORDER / 2;
                    if k == 2 {
                        let m = self.ltp_mem_length;
                        self.out_buf[m..m + 2 * subfr].copy_from_slice(&xq[..2 * subfr]);
                    }
                    let len = self.ltp_mem_length - start;
                    let from = start + k * subfr;
                    lpc_analysis_filter(
                        &mut s_ltp[start..self.ltp_mem_length],
                        &self.out_buf[from..from + len],
                        &a_q12[..order],
                    );
                    if k == 0 {
                        inv_gain_q31 = lshift(smulwb(inv_gain_q31, ctrl.ltp_scale_q14), 2);
                    }
                    for i in 0..lag + LTP_ORDER / 2 {
                        s_ltp_q15[s_ltp_buf_idx - i - 1] =
                            smulwb(inv_gain_q31, i32::from(s_ltp[self.ltp_mem_length - i - 1]));
                    }
                } else if gain_adj_q16 != 1 << 16 {
                    for i in 0..lag + LTP_ORDER / 2 {
                        let at = s_ltp_buf_idx - i - 1;
                        s_ltp_q15[at] = smulww(gain_adj_q16, s_ltp_q15[at]);
                    }
                }
            }

            let exc = &self.exc_q14[k * subfr..(k + 1) * subfr];
            let res: &[i32] = if signal_type == TYPE_VOICED {
                let first = s_ltp_buf_idx - lag + LTP_ORDER / 2;
                for (i, pred) in (first..first + subfr).enumerate() {
                    let mut ltp_pred_q13 = 2i32;
                    for (j, &b) in b_q14.iter().enumerate() {
                        ltp_pred_q13 = smlawb(ltp_pred_q13, s_ltp_q15[pred - j], i32::from(b));
                    }
                    res_q14[i] = exc[i].wrapping_add(lshift(ltp_pred_q13, 1));
                    s_ltp_q15[s_ltp_buf_idx] = lshift(res_q14[i], 1);
                    s_ltp_buf_idx += 1;
                }
                &res_q14[..subfr]
            } else {
                exc
            };

            let out = &mut xq[k * subfr..(k + 1) * subfr];
            for i in 0..subfr {
                let mut lpc_pred_q10 = (order >> 1) as i32;
                for j in 0..order {
                    lpc_pred_q10 = smlawb(
                        lpc_pred_q10,
                        s_lpc[MAX_LPC_ORDER + i - 1 - j],
                        i32::from(a_q12[j]),
                    );
                }
                s_lpc[MAX_LPC_ORDER + i] = res[i].wrapping_add(lshift(lpc_pred_q10, 4));
                out[i] = sat16(rshift_round(smulww(s_lpc[MAX_LPC_ORDER + i], gain_q10), 8)) as i16;
            }
            s_lpc.copy_within(subfr..subfr + MAX_LPC_ORDER, 0);
        }
        self.s_lpc_q14_buf.copy_from_slice(&s_lpc[..MAX_LPC_ORDER]);
    }

    /// Decodes one frame into `out`, or conceals it when `lost`; the
    /// samples written.
    pub fn decode_frame(
        &mut self,
        rd: &mut RangeDecoder,
        out: &mut [i16],
        lost: bool,
        cond: CondCoding,
    ) -> usize {
        let mut ctrl = Control::default();
        let mut l = self.frame_length;
        if !lost {
            let frame_index = self.n_frames_decoded;
            self.decode_indices(rd, frame_index, false, cond);
            let mut pulses = [0i32; MAX_FRAME_LENGTH];
            decode_pulses(
                rd,
                &mut pulses,
                i32::from(self.indices.signal_type),
                i32::from(self.indices.quant_offset_type),
                self.frame_length,
            );
            self.decode_parameters(&mut ctrl, cond);
            l = self.frame_length;
            self.decode_core(&mut ctrl, &mut out[..l], &pulses);
            Plc::run(self, &mut ctrl, &mut out[..l], false);
            self.loss_cnt = 0;
            self.prev_signal_type = i32::from(self.indices.signal_type);
            self.first_frame_after_reset = false;
        } else {
            Plc::run(self, &mut ctrl, &mut out[..l], true);
        }

        let mv = self.ltp_mem_length - self.frame_length;
        self.out_buf
            .copy_within(self.frame_length..self.frame_length + mv, 0);
        self.out_buf[mv..mv + self.frame_length].copy_from_slice(&out[..self.frame_length]);

        Plc::glue_frames(self, &mut out[..l]);
        Cng::run(self, &ctrl, &mut out[..l]);
        self.lag_prev = ctrl.pitch_l[self.nb_subfr - 1];
        l
    }
}

/// Reads a frame's excitation pulses, signed.
pub fn decode_pulses(
    rd: &mut RangeDecoder,
    pulses: &mut [i32; MAX_FRAME_LENGTH],
    signal_type: i32,
    quant_offset_type: i32,
    frame_length: usize,
) {
    let rate_level = rd.icdf(&RATE_LEVELS_ICDF[(signal_type >> 1) as usize & 1], 8);
    let rate_level = rate_level.min(N_RATE_LEVELS - 2);
    let mut iter = frame_length / SHELL_FRAME;
    if iter * SHELL_FRAME < frame_length {
        iter += 1;
    }
    let mut sum_pulses = [0i32; MAX_FRAME_LENGTH / SHELL_FRAME];
    let mut n_lshifts = [0i32; MAX_FRAME_LENGTH / SHELL_FRAME];
    let table = |level: usize| &PULSES_PER_BLOCK_ICDF[level * 18..level * 18 + 18];
    for i in 0..iter {
        sum_pulses[i] = rd.icdf(table(rate_level), 8) as i32;
        while sum_pulses[i] == MAX_PULSES as i32 + 1 {
            n_lshifts[i] += 1;
            let shift = usize::from(n_lshifts[i] == 10);
            let last = &PULSES_PER_BLOCK_ICDF[(N_RATE_LEVELS - 1) * 18 + shift..];
            sum_pulses[i] = rd.icdf(last, 8) as i32;
        }
    }
    for i in 0..iter {
        let block = &mut pulses[i * SHELL_FRAME..(i + 1) * SHELL_FRAME];
        if sum_pulses[i] > 0 {
            shell_decoder(block, rd, sum_pulses[i] as usize);
        } else {
            block.fill(0);
        }
    }
    for i in 0..iter {
        let n = n_lshifts[i];
        if n > 0 {
            let block = &mut pulses[i * SHELL_FRAME..(i + 1) * SHELL_FRAME];
            for p in block.iter_mut() {
                let mut abs_q = *p;
                for _ in 0..n {
                    abs_q = (abs_q << 1) + rd.icdf(&LSB_ICDF, 8) as i32;
                }
                *p = abs_q;
            }
            sum_pulses[i] |= n << 5;
        }
    }
    // The signs.
    let base = 7 * (quant_offset_type + 2 * signal_type).clamp(0, 5) as usize;
    let blocks = (frame_length + SHELL_FRAME / 2) >> 4;
    for i in 0..blocks.min(iter) {
        let p = sum_pulses[i];
        if p > 0 {
            let icdf = [SIGN_ICDF[base + (p & 0x1f).min(6) as usize], 0];
            for q in pulses[i * SHELL_FRAME..(i + 1) * SHELL_FRAME].iter_mut() {
                if *q > 0 {
                    *q *= ((rd.icdf(&icdf, 8) as i32) << 1) - 1;
                }
            }
        }
    }
}

fn split(rd: &mut RangeDecoder, p: usize, table: &[u8; 152]) -> (usize, usize) {
    if p > 0 {
        let at = usize::from(SHELL_CODE_TABLE_OFFSETS[p.min(16)]);
        let a = rd.icdf(&table[at..], 8).min(p);
        (a, p - a)
    } else {
        (0, 0)
    }
}

/// Splits `pulses4` pulses over a block of 16 samples, halving recursively.
fn shell_decoder(out: &mut [i32], rd: &mut RangeDecoder, pulses4: usize) {
    let t0 = &SHELL_CODE_TABLE0;
    let t1 = &SHELL_CODE_TABLE1;
    let t2 = &SHELL_CODE_TABLE2;
    let t3 = &SHELL_CODE_TABLE3;
    let mut p3 = [0usize; 2];
    let mut p2 = [0usize; 4];
    let mut p1 = [0usize; 8];
    let mut p0 = [0usize; 16];
    (p3[0], p3[1]) = split(rd, pulses4, t3);
    (p2[0], p2[1]) = split(rd, p3[0], t2);
    (p1[0], p1[1]) = split(rd, p2[0], t1);
    (p0[0], p0[1]) = split(rd, p1[0], t0);
    (p0[2], p0[3]) = split(rd, p1[1], t0);
    (p1[2], p1[3]) = split(rd, p2[1], t1);
    (p0[4], p0[5]) = split(rd, p1[2], t0);
    (p0[6], p0[7]) = split(rd, p1[3], t0);
    (p2[2], p2[3]) = split(rd, p3[1], t2);
    (p1[4], p1[5]) = split(rd, p2[2], t1);
    (p0[8], p0[9]) = split(rd, p1[4], t0);
    (p0[10], p0[11]) = split(rd, p1[5], t0);
    (p1[6], p1[7]) = split(rd, p2[3], t1);
    (p0[12], p0[13]) = split(rd, p1[6], t0);
    (p0[14], p0[15]) = split(rd, p1[7], t0);
    for (o, &p) in out.iter_mut().zip(p0.iter()) {
        *o = p as i32;
    }
}
