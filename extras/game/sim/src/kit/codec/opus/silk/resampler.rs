//! The resampler from SILK's internal rate (8, 12 or 16 kHz) to 48 kHz: a
//! 2x allpass upsampler followed by a 12-phase FIR interpolator, after a
//! short input delay that lines every rate up with the same overall delay.

use super::fixed::*;
use super::tables::{RESAMPLER_FRAC_FIR_12, RESAMPLER_UP2_HQ_0, RESAMPLER_UP2_HQ_1};

const ORDER_FIR_12: usize = 8;
const MAX_BATCH_MS: i32 = 10;
const MAX_BATCH_IN: usize = 10 * 48;
const OUT_HZ: i32 = 48_000;

/// One channel's resampler state.
#[derive(Clone)]
pub struct Resampler {
    s_iir: [i32; 6],
    s_fir: [i16; ORDER_FIR_12],
    delay_buf: [i16; 48],
    batch_size: usize,
    inv_ratio_q16: i32,
    fs_in_khz: usize,
    input_delay: usize,
}

impl Resampler {
    /// A resampler from `fs_in_hz` (8000, 12000 or 16000) to 48 kHz.
    pub fn new(fs_in_hz: i32) -> Resampler {
        let fs_in_hz = match fs_in_hz {
            8000 | 12000 => fs_in_hz,
            _ => 16000,
        };
        let input_delay = match fs_in_hz {
            8000 => 0,
            12000 => 4,
            _ => 7,
        };
        let fs_in_khz = (fs_in_hz / 1000) as usize;
        // Upsampling past 2x always goes through the 2x upsampler, so the
        // ratio is taken against twice the input rate and rounded up.
        let mut inv_ratio_q16 = lshift((fs_in_hz << 15) / OUT_HZ, 2);
        while smulww(inv_ratio_q16, OUT_HZ) < (fs_in_hz << 1) {
            inv_ratio_q16 += 1;
        }
        Resampler {
            s_iir: [0; 6],
            s_fir: [0; ORDER_FIR_12],
            delay_buf: [0; 48],
            batch_size: fs_in_khz * MAX_BATCH_MS as usize,
            inv_ratio_q16,
            fs_in_khz,
            input_delay,
        }
    }

    /// Resamples `input`, at least 1 ms of it, into `out`, which holds 48
    /// kHz worth of it; the frames written.
    pub fn process(&mut self, out: &mut [i16], input: &[i16]) -> usize {
        let fs_in = self.fs_in_khz;
        let in_len = input.len();
        if in_len < fs_in || out.len() < in_len * 48 / fs_in {
            return 0;
        }
        let delay = self.input_delay;
        let n = fs_in - delay;
        self.delay_buf[delay..fs_in].copy_from_slice(&input[..n]);
        let delay_buf = self.delay_buf;
        self.iir_fir(&mut out[..48], &delay_buf[..fs_in]);
        let rest = self.iir_fir(&mut out[48..], &input[n..in_len - delay]);
        self.delay_buf[..delay].copy_from_slice(&input[in_len - delay..]);
        48 + rest
    }

    fn up2_hq(s: &mut [i32; 6], out: &mut [i16], input: &[i16]) {
        let c0 = RESAMPLER_UP2_HQ_0.map(i32::from);
        let c1 = RESAMPLER_UP2_HQ_1.map(i32::from);
        for (k, &x) in input.iter().enumerate() {
            let in32 = i32::from(x) << 10;
            let y = in32.wrapping_sub(s[0]);
            let xx = smulwb(y, c0[0]);
            let out1 = s[0].wrapping_add(xx);
            s[0] = in32.wrapping_add(xx);
            let y = out1.wrapping_sub(s[1]);
            let xx = smulwb(y, c0[1]);
            let out2 = s[1].wrapping_add(xx);
            s[1] = out1.wrapping_add(xx);
            let y = out2.wrapping_sub(s[2]);
            let xx = smlawb(y, y, c0[2]);
            let out1 = s[2].wrapping_add(xx);
            s[2] = out2.wrapping_add(xx);
            out[2 * k] = sat16(rshift_round(out1, 10)) as i16;

            let y = in32.wrapping_sub(s[3]);
            let xx = smulwb(y, c1[0]);
            let out1 = s[3].wrapping_add(xx);
            s[3] = in32.wrapping_add(xx);
            let y = out1.wrapping_sub(s[4]);
            let xx = smulwb(y, c1[1]);
            let out2 = s[4].wrapping_add(xx);
            s[4] = out1.wrapping_add(xx);
            let y = out2.wrapping_sub(s[5]);
            let xx = smlawb(y, y, c1[2]);
            let out1 = s[5].wrapping_add(xx);
            s[5] = out2.wrapping_add(xx);
            out[2 * k + 1] = sat16(rshift_round(out1, 10)) as i16;
        }
    }

    fn iir_fir(&mut self, out: &mut [i16], mut input: &[i16]) -> usize {
        let mut buf = [0i16; 2 * MAX_BATCH_IN + ORDER_FIR_12];
        buf[..ORDER_FIR_12].copy_from_slice(&self.s_fir);
        let incr = self.inv_ratio_q16;
        let mut at = 0usize;
        let mut n_in;
        loop {
            n_in = input.len().min(self.batch_size);
            Self::up2_hq(
                &mut self.s_iir,
                &mut buf[ORDER_FIR_12..ORDER_FIR_12 + 2 * n_in],
                &input[..n_in],
            );
            let max_index_q16 = (n_in as i32) << 17;
            let mut index_q16 = 0i32;
            while index_q16 < max_index_q16 {
                let table_index = smulwb(index_q16 & 0xffff, 12) as usize;
                let b = &buf[(index_q16 >> 16) as usize..];
                let f = &RESAMPLER_FRAC_FIR_12[table_index];
                let g = &RESAMPLER_FRAC_FIR_12[11 - table_index];
                let taps = [f[0], f[1], f[2], f[3], g[3], g[2], g[1], g[0]];
                let mut res_q15 = 0i32;
                for (&x, &c) in b[..8].iter().zip(taps.iter()) {
                    res_q15 = res_q15.wrapping_add(i32::from(x) * i32::from(c));
                }
                if let Some(o) = out.get_mut(at) {
                    *o = sat16(rshift_round(res_q15, 15)) as i16;
                }
                at += 1;
                index_q16 += incr;
            }
            input = &input[n_in..];
            if !input.is_empty() {
                buf.copy_within(2 * n_in..2 * n_in + ORDER_FIR_12, 0);
            } else {
                break;
            }
        }
        self.s_fir
            .copy_from_slice(&buf[2 * n_in..2 * n_in + ORDER_FIR_12]);
        at.min(out.len())
    }
}
