//! The CELT layer: band energies, shapes by pyramid vector quantisation,
//! an inverse MDCT with a low-overlap window, the pitch post-filter and
//! de-emphasis. Floating point, at 48 kHz, one or two channels.

mod bands;
mod energy;
mod mdct;
mod rate;
mod tables;

use alloc::boxed::Box;
use std::sync::OnceLock;

use super::range::{BITRES, RangeDecoder};
use bands::{
    BandParams, BandScratch, anti_collapse, lcg_rand, quant_all_bands, renormalise_vector,
};
use mdct::{Mdct, MdctScratch, OVERLAP};
use tables::{E_MEANS, EBANDS, WINDOW};

/// Bands of the 48 kHz mode.
pub const NB_EBANDS: usize = 21;
/// The widest band, at 20 ms: 22 bins of 8.
pub const MAX_BAND: usize = 176;

pub const SPREAD_NONE: u32 = 0;
pub const SPREAD_NORMAL: u32 = 2;
pub const SPREAD_AGGRESSIVE: u32 = 3;

/// The longest frame, 20 ms.
pub const MAX_FRAME: usize = 960;
const SHORT_MDCT: usize = 120;
const MAX_LM: usize = 3;
const DECODE_BUFFER: usize = 2048;
const MAX_PERIOD: usize = 1024;
const COMB_MIN_PERIOD: usize = 15;
const PREEMPH: f32 = 0.850_006_1;

const TRIM_ICDF: [u8; 11] = [126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0];
const SPREAD_ICDF: [u8; 4] = [25, 23, 2, 0];
const TAPSET_ICDF: [u8; 3] = [2, 1, 0];
const TF_SELECT: [[i8; 8]; 4] = [
    [0, -1, 0, -1, 0, -1, 0, -1],
    [0, -1, 0, -2, 1, 0, 1, -1],
    [0, -2, 0, -3, 2, 0, 1, -1],
    [0, -2, 0, -3, 3, 0, 1, -1],
];
const COMB_GAINS: [[f32; 3]; 3] = [
    [0.306_640_63, 0.217_041_02, 0.129_638_67],
    [0.463_867_2, 0.268_066_4, 0.0],
    [0.799_804_7, 0.100_097_66, 0.0],
];

/// The overlap window's `i`th value, `i` below 120.
pub fn window(i: usize) -> f32 {
    WINDOW[i]
}

fn mdct() -> &'static Mdct {
    static MDCT: OnceLock<Mdct> = OnceLock::new();
    MDCT.get_or_init(Mdct::new)
}

/// The per-band integers one frame's allocation works in.
pub struct Scratch {
    pub cap: [i32; NB_EBANDS],
    pub offsets: [i32; NB_EBANDS],
    pub pulses: [i32; NB_EBANDS],
    pub fine_quant: [i32; NB_EBANDS],
    pub fine_priority: [i32; NB_EBANDS],
    pub tf_res: [i32; NB_EBANDS],
}

/// What carries from one frame to the next.
#[derive(Clone)]
struct History {
    rng: u32,
    loss_count: u32,
    postfilter_period: usize,
    postfilter_period_old: usize,
    postfilter_gain: f32,
    postfilter_gain_old: f32,
    postfilter_tapset: usize,
    postfilter_tapset_old: usize,
    preemph_mem: [f32; 2],
    /// Per channel: the synthesis history, then the overlap for the next
    /// frame.
    decode_mem: [[f32; DECODE_BUFFER + OVERLAP]; 2],
    old_band_e: [f32; 2 * NB_EBANDS],
    old_log_e: [f32; 2 * NB_EBANDS],
    old_log_e2: [f32; 2 * NB_EBANDS],
    background_log_e: [f32; 2 * NB_EBANDS],
}

impl History {
    fn new() -> History {
        History {
            rng: 0,
            loss_count: 0,
            postfilter_period: 0,
            postfilter_period_old: 0,
            postfilter_gain: 0.0,
            postfilter_gain_old: 0.0,
            postfilter_tapset: 0,
            postfilter_tapset_old: 0,
            preemph_mem: [0.0; 2],
            decode_mem: [[0.0; DECODE_BUFFER + OVERLAP]; 2],
            old_band_e: [0.0; 2 * NB_EBANDS],
            old_log_e: [-28.0; 2 * NB_EBANDS],
            old_log_e2: [-28.0; 2 * NB_EBANDS],
            background_log_e: [0.0; 2 * NB_EBANDS],
        }
    }
}

struct Work {
    freq: [f32; 2 * MAX_FRAME],
    x: [f32; 2 * MAX_FRAME],
    band_e: [f32; 2 * NB_EBANDS],
    collapse: [u8; 2 * NB_EBANDS],
    imdct: [f32; MAX_FRAME + OVERLAP],
    s: Scratch,
    bands: BandScratch,
    mdct: MdctScratch,
}

/// A CELT decoder of one or two output channels; every buffer is allocated
/// when it is made.
pub struct CeltDecoder {
    channels: usize,
    h: Box<History>,
    w: Box<Work>,
}

/// The parts of a frame the Opus layer chooses.
#[derive(Clone, Copy)]
pub struct FrameParams {
    /// The channels coded in this frame.
    pub stream_channels: usize,
    /// The first band coded: 0, or 17 under SILK.
    pub start: usize,
    /// One past the last band coded, by bandwidth.
    pub end: usize,
}

impl CeltDecoder {
    pub fn new(channels: usize) -> CeltDecoder {
        mdct();
        CeltDecoder {
            channels: channels.clamp(1, 2),
            h: Box::new(History::new()),
            w: Box::new(Work {
                freq: [0.0; 2 * MAX_FRAME],
                x: [0.0; 2 * MAX_FRAME],
                band_e: [0.0; 2 * NB_EBANDS],
                collapse: [0; 2 * NB_EBANDS],
                imdct: [0.0; MAX_FRAME + OVERLAP],
                s: Scratch {
                    cap: [0; NB_EBANDS],
                    offsets: [0; NB_EBANDS],
                    pulses: [0; NB_EBANDS],
                    fine_quant: [0; NB_EBANDS],
                    fine_priority: [0; NB_EBANDS],
                    tf_res: [0; NB_EBANDS],
                },
                bands: BandScratch::new(),
                mdct: MdctScratch::new(),
            }),
        }
    }

    /// Forgets every frame decoded so far.
    pub fn reset(&mut self) {
        *self.h = History::new();
    }

    /// The range coder's state after the last frame.
    pub fn final_range(&self) -> u32 {
        self.h.rng
    }

    /// Decodes one frame of `n` samples (120, 240, 480 or 960) from `dec`,
    /// which holds `len` bytes, into `pcm`, interleaved. `None` conceals a
    /// lost frame.
    pub fn decode(
        &mut self,
        dec: Option<&mut RangeDecoder>,
        len: usize,
        p: FrameParams,
        n: usize,
        pcm: &mut [f32],
    ) {
        let lm = match n {
            120 => 0,
            240 => 1,
            480 => 2,
            _ => 3,
        };
        let n = SHORT_MDCT << lm;
        let p = FrameParams {
            stream_channels: p.stream_channels.clamp(1, 2),
            start: p.start.min(NB_EBANDS - 1),
            end: p.end.clamp(p.start.min(NB_EBANDS - 1) + 1, NB_EBANDS),
        };
        match dec {
            Some(dec) if len > 1 => self.decode_frame(dec, len, p, lm, n, pcm),
            _ => self.decode_lost(p, lm, n, pcm),
        }
    }

    fn decode_frame(
        &mut self,
        dec: &mut RangeDecoder,
        len: usize,
        p: FrameParams,
        lm: usize,
        n: usize,
        pcm: &mut [f32],
    ) {
        let cc = self.channels;
        let c = p.stream_channels;
        let (start, end) = (p.start, p.end);
        let m = 1usize << lm;
        let eff_end = end;
        let h = &mut *self.h;
        let w = &mut *self.w;

        if c == 1 {
            for i in 0..NB_EBANDS {
                h.old_band_e[i] = h.old_band_e[i].max(h.old_band_e[NB_EBANDS + i]);
            }
        }

        let total_bits = len as i32 * 8;
        let mut tell = dec.tell();
        let silence = if tell >= total_bits {
            true
        } else if tell == 1 {
            dec.bit_logp(15)
        } else {
            false
        };
        if silence {
            // The rest of the frame reads as if every bit were spent.
            tell = total_bits;
            dec.skip_to(total_bits);
        }

        let mut postfilter_gain = 0.0f32;
        let mut postfilter_pitch = 0usize;
        let mut postfilter_tapset = 0usize;
        if start == 0 && tell + 16 <= total_bits {
            if dec.bit_logp(1) {
                let octave = dec.uint(6);
                postfilter_pitch = ((16u32 << octave) + dec.bits(4 + octave) - 1) as usize;
                let qg = dec.bits(3);
                if dec.tell() + 2 <= total_bits {
                    postfilter_tapset = dec.icdf(&TAPSET_ICDF, 2);
                }
                postfilter_gain = 0.093_75 * (qg + 1) as f32;
            }
            tell = dec.tell();
        }

        let is_transient = if lm > 0 && tell + 3 <= total_bits {
            let t = dec.bit_logp(3);
            tell = dec.tell();
            t
        } else {
            false
        };
        let short_blocks = is_transient;

        let intra = tell + 3 <= total_bits && dec.bit_logp(3);
        energy::unquant_coarse(start, end, &mut h.old_band_e, intra, dec, c, lm);

        tf_decode(start, end, is_transient, &mut w.s.tf_res, lm, dec);

        tell = dec.tell();
        let spread = if tell + 4 <= total_bits {
            dec.icdf(&SPREAD_ICDF, 5) as u32
        } else {
            SPREAD_NORMAL
        };

        rate::init_caps(&mut w.s.cap, lm as i32, c as i32);

        let mut dynalloc_logp = 6i32;
        let mut total_frac = total_bits << BITRES;
        let mut tell_frac = dec.tell_frac() as i32;
        for i in start..end {
            let width = (c as i32 * i32::from(EBANDS[i + 1] - EBANDS[i])) << lm;
            let quanta = (width << BITRES).min((6 << BITRES).max(width));
            let mut loop_logp = dynalloc_logp;
            let mut boost = 0;
            while tell_frac + (loop_logp << BITRES) < total_frac && boost < w.s.cap[i] {
                let flag = dec.bit_logp(loop_logp as u32);
                tell_frac = dec.tell_frac() as i32;
                if !flag {
                    break;
                }
                boost += quanta;
                total_frac -= quanta;
                loop_logp = 1;
            }
            w.s.offsets[i] = boost;
            if boost > 0 {
                dynalloc_logp = 2.max(dynalloc_logp - 1);
            }
        }
        w.s.offsets[..start].fill(0);

        let alloc_trim = if tell_frac + (6 << BITRES) <= total_frac {
            dec.icdf(&TRIM_ICDF, 7) as i32
        } else {
            5
        };

        let mut bits = ((len as i32 * 8) << BITRES) - dec.tell_frac() as i32 - 1;
        let anti_collapse_rsv = if is_transient && lm >= 2 && bits >= ((lm as i32 + 2) << BITRES) {
            1 << BITRES
        } else {
            0
        };
        bits -= anti_collapse_rsv;
        let alloc = rate::compute_allocation(
            start, end, alloc_trim, bits, c as i32, lm as i32, dec, &mut w.s,
        );

        energy::unquant_fine(start, end, &mut h.old_band_e, &w.s.fine_quant, dec, c);

        // Shapes.
        for ch in 0..c {
            let x = &mut w.x[ch * n..(ch + 1) * n];
            x[..m * EBANDS[start] as usize].fill(0.0);
            x[m * EBANDS[eff_end] as usize..].fill(0.0);
        }
        {
            let params = BandParams {
                start,
                end,
                pulses: &w.s.pulses,
                short_blocks,
                spread,
                dual_stereo: alloc.dual_stereo,
                intensity: alloc.intensity,
                tf_res: &w.s.tf_res,
                total_bits: ((len as i32) * (8 << BITRES)) - anti_collapse_rsv,
                balance: alloc.balance,
                lm: lm as i32,
                coded_bands: alloc.coded_bands,
            };
            let (x, rest) = w.x.split_at_mut(n);
            let y = if c == 2 { Some(&mut rest[..n]) } else { None };
            quant_all_bands(
                &params,
                x,
                y,
                &mut w.collapse,
                dec,
                &mut h.rng,
                &mut w.bands,
            );
        }

        let anti_collapse_on = anti_collapse_rsv > 0 && dec.bits(1) != 0;

        energy::unquant_finalise(
            start,
            end,
            &mut h.old_band_e,
            &w.s.fine_quant,
            &w.s.fine_priority,
            len as i32 * 8 - dec.tell(),
            dec,
            c,
        );

        if anti_collapse_on {
            anti_collapse(
                &mut w.x,
                &w.collapse,
                lm as i32,
                c,
                n,
                start,
                end,
                &h.old_band_e,
                &h.old_log_e,
                &h.old_log_e2,
                &w.s.pulses,
                h.rng,
            );
        }

        log2_amp(start, end, &mut w.band_e, &h.old_band_e, c);

        if silence {
            w.band_e.fill(0.0);
            h.old_band_e.fill(-28.0);
        }

        denormalise_bands(&w.x, &mut w.freq, &w.band_e, eff_end, c, m, n);

        for mem in h.decode_mem.iter_mut().take(cc) {
            mem.copy_within(n..DECODE_BUFFER, 0);
        }
        for ch in 0..c {
            w.freq[ch * n..ch * n + m * EBANDS[start] as usize].fill(0.0);
            let bound = m * EBANDS[eff_end] as usize;
            w.freq[ch * n + bound..(ch + 1) * n].fill(0.0);
        }
        if cc == 2 && c == 1 {
            let (a, b) = w.freq.split_at_mut(n);
            b[..n].copy_from_slice(&a[..n]);
        }
        if cc == 1 && c == 2 {
            for i in 0..n {
                w.freq[i] = 0.5 * (w.freq[i] + w.freq[n + i]);
            }
        }

        inverse_mdcts(w, h, short_blocks, cc, lm, n);
        self::postfilter(
            h,
            cc,
            lm,
            n,
            postfilter_pitch,
            postfilter_gain,
            postfilter_tapset,
        );

        if c == 1 {
            let (a, b) = h.old_band_e.split_at_mut(NB_EBANDS);
            b.copy_from_slice(a);
        }
        if !is_transient {
            h.old_log_e2 = h.old_log_e;
            h.old_log_e = h.old_band_e;
            for i in 0..2 * NB_EBANDS {
                h.background_log_e[i] =
                    (h.background_log_e[i] + m as f32 * 0.001).min(h.old_band_e[i]);
            }
        } else {
            for i in 0..2 * NB_EBANDS {
                h.old_log_e[i] = h.old_log_e[i].min(h.old_band_e[i]);
            }
        }
        for ch in 0..2 {
            for i in (0..start).chain(end..NB_EBANDS) {
                h.old_band_e[ch * NB_EBANDS + i] = 0.0;
                h.old_log_e[ch * NB_EBANDS + i] = -28.0;
                h.old_log_e2[ch * NB_EBANDS + i] = -28.0;
            }
        }
        h.rng = dec.range();

        deemphasis(h, cc, n, pcm);
        h.loss_count = 0;
    }

    /// Conceals a lost frame with noise shaped by the last band energies,
    /// fading out.
    fn decode_lost(&mut self, p: FrameParams, lm: usize, n: usize, pcm: &mut [f32]) {
        let cc = self.channels;
        let (start, end) = (p.start, p.end);
        let m = 1usize << lm;
        let h = &mut *self.h;
        let w = &mut *self.w;

        if h.loss_count >= 5 {
            log2_amp(start, end, &mut w.band_e, &h.background_log_e, cc);
        } else {
            let decay = if h.loss_count == 0 { 1.5 } else { 0.5 };
            for ch in 0..cc {
                for i in start..end {
                    h.old_band_e[ch * NB_EBANDS + i] -= decay;
                }
            }
            log2_amp(start, end, &mut w.band_e, &h.old_band_e, cc);
        }
        let mut seed = h.rng;
        for ch in 0..cc {
            let x = &mut w.x[ch * n..(ch + 1) * n];
            x.fill(0.0);
            for i in start..NB_EBANDS {
                let b0 = m * EBANDS[i] as usize;
                let b1 = m * EBANDS[i + 1] as usize;
                for v in x[b0..b1].iter_mut() {
                    seed = lcg_rand(seed);
                    *v = ((seed as i32) >> 20) as f32;
                }
                renormalise_vector(&mut x[b0..b1], 1.0);
            }
            x[m * EBANDS[end] as usize..].fill(0.0);
        }
        h.rng = seed;
        denormalise_bands(&w.x, &mut w.freq, &w.band_e, NB_EBANDS, cc, m, n);
        for ch in 0..cc {
            h.decode_mem[ch].copy_within(n..DECODE_BUFFER, 0);
            w.freq[ch * n..ch * n + m * EBANDS[start] as usize].fill(0.0);
            let bound = m * EBANDS[end] as usize;
            w.freq[ch * n + bound..(ch + 1) * n].fill(0.0);
        }
        inverse_mdcts(w, h, false, cc, lm, n);
        deemphasis(h, cc, n, pcm);
        h.loss_count += 1;
    }
}

/// Reads the per-band time-frequency resolution changes.
fn tf_decode(
    start: usize,
    end: usize,
    is_transient: bool,
    tf_res: &mut [i32; NB_EBANDS],
    lm: usize,
    dec: &mut RangeDecoder,
) {
    let mut budget = dec.storage() as u32 * 8;
    let mut tell = dec.tell() as u32;
    let mut logp: u32 = if is_transient { 2 } else { 4 };
    let tf_select_rsv = lm > 0 && tell + logp < budget;
    budget -= u32::from(tf_select_rsv);
    let mut tf_changed = 0usize;
    let mut curr = 0usize;
    for slot in tf_res.iter_mut().take(end).skip(start) {
        if tell + logp <= budget {
            curr ^= usize::from(dec.bit_logp(logp));
            tell = dec.tell() as u32;
            tf_changed |= curr;
        }
        *slot = curr as i32;
        logp = if is_transient { 4 } else { 5 };
    }
    let t = 4 * usize::from(is_transient);
    let mut tf_select = 0usize;
    if tf_select_rsv && TF_SELECT[lm][t + tf_changed] != TF_SELECT[lm][t + 2 + tf_changed] {
        tf_select = usize::from(dec.bit_logp(1));
    }
    for slot in tf_res.iter_mut().take(end).skip(start) {
        *slot = i32::from(TF_SELECT[lm][t + 2 * tf_select + *slot as usize]);
    }
}

/// Band energies from their log2 values, zero outside `[start, end)`.
fn log2_amp(
    start: usize,
    end: usize,
    band_e: &mut [f32; 2 * NB_EBANDS],
    old: &[f32; 2 * NB_EBANDS],
    c: usize,
) {
    for ch in 0..c {
        for i in 0..NB_EBANDS {
            band_e[ch * NB_EBANDS + i] = if i >= start && i < end {
                let lg = (old[ch * NB_EBANDS + i] + E_MEANS[i]).min(32.0);
                lg.exp2()
            } else {
                0.0
            };
        }
    }
}

/// Scales each band's unit shape by its energy.
fn denormalise_bands(
    x: &[f32; 2 * MAX_FRAME],
    freq: &mut [f32; 2 * MAX_FRAME],
    band_e: &[f32; 2 * NB_EBANDS],
    end: usize,
    c: usize,
    m: usize,
    n: usize,
) {
    for ch in 0..c {
        let f = &mut freq[ch * n..(ch + 1) * n];
        let xs = &x[ch * n..(ch + 1) * n];
        for i in 0..end {
            let g = band_e[ch * NB_EBANDS + i];
            let (b0, b1) = (m * EBANDS[i] as usize, m * EBANDS[i + 1] as usize);
            for j in b0..b1 {
                f[j] = xs[j] * g;
            }
        }
        f[m * EBANDS[end] as usize..].fill(0.0);
    }
}

/// The inverse transforms of every block and channel, overlap-added into
/// the synthesis history.
fn inverse_mdcts(
    w: &mut Work,
    h: &mut History,
    short_blocks: bool,
    cc: usize,
    lm: usize,
    n: usize,
) {
    let mdct = mdct();
    let (n2, blocks, shift) = if short_blocks {
        (SHORT_MDCT, 1usize << lm, MAX_LM)
    } else {
        (n, 1, MAX_LM - lm)
    };
    for ch in 0..cc {
        let x = &mut w.imdct;
        x[..OVERLAP].fill(0.0);
        for b in 0..blocks {
            let input = &w.freq[ch * n + b..];
            mdct.backward(input, blocks, &mut x[n2 * b..], shift, &mut w.mdct);
        }
        let mem = &mut h.decode_mem[ch];
        let out = DECODE_BUFFER - n;
        for j in 0..OVERLAP {
            mem[out + j] = x[j] + mem[DECODE_BUFFER + j];
        }
        mem[out + OVERLAP..out + n].copy_from_slice(&x[OVERLAP..n]);
        mem[DECODE_BUFFER..DECODE_BUFFER + OVERLAP].copy_from_slice(&x[n..n + OVERLAP]);
    }
}

/// The pitch post-filter, in place over the frame that starts at `at` in
/// `mem`: crossfades from the old period and gains to the new over the
/// overlap.
#[allow(clippy::too_many_arguments)]
fn comb_filter(
    mem: &mut [f32],
    at: usize,
    t0: usize,
    t1: usize,
    n: usize,
    g0: f32,
    g1: f32,
    tapset0: usize,
    tapset1: usize,
    overlap: usize,
) {
    if g0 == 0.0 && g1 == 0.0 {
        return;
    }
    let g00 = g0 * COMB_GAINS[tapset0][0];
    let g01 = g0 * COMB_GAINS[tapset0][1];
    let g02 = g0 * COMB_GAINS[tapset0][2];
    let g10 = g1 * COMB_GAINS[tapset1][0];
    let g11 = g1 * COMB_GAINS[tapset1][1];
    let g12 = g1 * COMB_GAINS[tapset1][2];
    let overlap = overlap.min(n);
    for (i, &win) in WINDOW.iter().enumerate().take(overlap) {
        let k = at + i;
        let f = win * win;
        let nf = 1.0 - f;
        mem[k] = mem[k]
            + (nf * g00) * mem[k - t0]
            + (nf * g01) * mem[k - t0 - 1]
            + (nf * g01) * mem[k - t0 + 1]
            + (nf * g02) * mem[k - t0 - 2]
            + (nf * g02) * mem[k - t0 + 2]
            + (f * g10) * mem[k - t1]
            + (f * g11) * mem[k - t1 - 1]
            + (f * g11) * mem[k - t1 + 1]
            + (f * g12) * mem[k - t1 - 2]
            + (f * g12) * mem[k - t1 + 2];
    }
    for i in overlap..n {
        let k = at + i;
        mem[k] = mem[k]
            + g10 * mem[k - t1]
            + g11 * mem[k - t1 - 1]
            + g11 * mem[k - t1 + 1]
            + g12 * mem[k - t1 - 2]
            + g12 * mem[k - t1 + 2];
    }
}

fn postfilter(
    h: &mut History,
    cc: usize,
    lm: usize,
    n: usize,
    pitch: usize,
    gain: f32,
    tapset: usize,
) {
    h.postfilter_period = h.postfilter_period.max(COMB_MIN_PERIOD);
    h.postfilter_period_old = h.postfilter_period_old.max(COMB_MIN_PERIOD);
    let pitch_c = pitch.clamp(COMB_MIN_PERIOD, MAX_PERIOD);
    let at = DECODE_BUFFER - n;
    for ch in 0..cc {
        let mem = &mut h.decode_mem[ch];
        comb_filter(
            mem,
            at,
            h.postfilter_period_old,
            h.postfilter_period,
            SHORT_MDCT,
            h.postfilter_gain_old,
            h.postfilter_gain,
            h.postfilter_tapset_old,
            h.postfilter_tapset,
            OVERLAP,
        );
        if lm != 0 {
            comb_filter(
                mem,
                at + SHORT_MDCT,
                h.postfilter_period,
                pitch_c,
                n - SHORT_MDCT,
                h.postfilter_gain,
                gain,
                h.postfilter_tapset,
                tapset,
                OVERLAP,
            );
        }
    }
    h.postfilter_period_old = h.postfilter_period;
    h.postfilter_gain_old = h.postfilter_gain;
    h.postfilter_tapset_old = h.postfilter_tapset;
    h.postfilter_period = pitch;
    h.postfilter_gain = gain;
    h.postfilter_tapset = tapset;
    if lm != 0 {
        h.postfilter_period_old = h.postfilter_period;
        h.postfilter_gain_old = h.postfilter_gain;
        h.postfilter_tapset_old = h.postfilter_tapset;
    }
}

/// Undoes the encoder's pre-emphasis and scales to `[-1, 1]`, interleaving
/// into `pcm`.
fn deemphasis(h: &mut History, cc: usize, n: usize, pcm: &mut [f32]) {
    let at = DECODE_BUFFER - n;
    for ch in 0..cc {
        let mut m = h.preemph_mem[ch];
        let x = &h.decode_mem[ch][at..at + n];
        for (j, &v) in x.iter().enumerate() {
            let tmp = v + m;
            m = PREEMPH * tmp;
            pcm[j * cc + ch] = tmp * (1.0 / 32768.0);
        }
        h.preemph_mem[ch] = m;
    }
}
