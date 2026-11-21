//! Band shapes: the pyramid vector quantiser's pulses, the recursive splits
//! of a band in time, frequency or between stereo channels, folding from
//! lower bands where no pulse was coded, and the anti-collapse noise.

use super::super::range::{BITRES, RangeDecoder, ilog};
use super::rate::{bits2pulses, get_pulses, pulses2bits};
use super::tables::{CACHE_BITS, CACHE_INDEX, EBANDS, LOG_N};
use super::{MAX_BAND, NB_EBANDS, SPREAD_AGGRESSIVE, SPREAD_NONE};

const QTHETA_OFFSET: i32 = 4;
const QTHETA_OFFSET_TWOPHASE: i32 = 16;
const MAX_PULSES: usize = 128;

/// The linear congruential generator folding and noise fill use.
#[inline]
pub fn lcg_rand(seed: u32) -> u32 {
    seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

#[inline]
fn frac_mul16(a: i32, b: i32) -> i32 {
    (16384 + a * b) >> 15
}

/// A cosine approximation that every platform computes alike; the
/// allocation depends on it.
fn bitexact_cos(x: i32) -> i32 {
    let tmp = (4096 + x * x) >> 13;
    let x2 = tmp;
    let x2 = (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)));
    1 + x2
}

fn bitexact_log2tan(isin: i32, icos: i32) -> i32 {
    let lc = ilog(icos as u32) as i32;
    let ls = ilog(isin as u32) as i32;
    let icos = icos << (15 - lc);
    let isin = isin << (15 - ls);
    (ls - lc) * (1 << 11) + frac_mul16(isin, frac_mul16(isin, -2597) + 7932)
        - frac_mul16(icos, frac_mul16(icos, -2597) + 7932)
}

fn isqrt32(mut val: u32) -> u32 {
    let mut g = 0u32;
    let mut bshift = ((ilog(val) as i32 - 1) >> 1) as u32;
    let mut b = 1u32 << bshift;
    loop {
        let t = ((g << 1) + b) << bshift;
        if t <= val {
            g += b;
            val -= t;
        }
        b >>= 1;
        if bshift == 0 {
            break;
        }
        bshift -= 1;
    }
    g
}

// -- the pulse vector -------------------------------------------------------

/// Decodes the `k` pulses of an `n`-dimensional vector into `y`, returning
/// its squared norm.
fn decode_pulses(y: &mut [i32], n: usize, k: usize, dec: &mut RangeDecoder) -> f32 {
    let mut u = [0u32; MAX_PULSES + 2];
    let k = k.min(MAX_PULSES);
    // Row n of U(n, 0..=k + 1).
    let len = k + 2;
    u[0] = 0;
    u[1] = 1;
    for (j, slot) in u.iter_mut().enumerate().take(len).skip(2) {
        *slot = ((j as u32) << 1) - 1;
    }
    for _ in 2..n {
        // u[j] = u[j] + u[j - 1] + u_prev[j - 1], from j = 1 on.
        let mut ui0 = 1u32;
        for j in 2..len {
            let ui1 = u[j].wrapping_add(u[j - 1]).wrapping_add(ui0);
            u[j - 1] = ui0;
            ui0 = ui1;
        }
        u[len - 1] = ui0;
    }
    let total = u[k].wrapping_add(u[k + 1]);
    let mut i = dec.uint(total.max(2));
    let mut kk = k;
    let mut yy = 0.0f32;
    for slot in y.iter_mut().take(n) {
        let p = u[kk + 1];
        let s: i32 = if i >= p { -1 } else { 0 };
        if s != 0 {
            i -= p;
        }
        let yj = kk;
        let mut p = u[kk];
        while p > i && kk > 0 {
            kk -= 1;
            p = u[kk];
        }
        i = i.wrapping_sub(p);
        let v = ((yj - kk) as i32 + s) ^ s;
        *slot = v;
        yy += (v * v) as f32;
        // u[j - 1] = u[j] - u[j - 1] - u_prev[j - 1]: the row before.
        let mut ui0 = 0u32;
        for j in 1..kk + 2 {
            let ui1 = u[j].wrapping_sub(u[j - 1]).wrapping_sub(ui0);
            u[j - 1] = ui0;
            ui0 = ui1;
        }
        u[kk + 1] = ui0;
    }
    yy
}

fn exp_rotation1(x: &mut [f32], len: usize, stride: usize, c: f32, s: f32) {
    if len <= stride {
        return;
    }
    for i in 0..len - stride {
        let x1 = x[i];
        let x2 = x[i + stride];
        x[i + stride] = c * x2 + s * x1;
        x[i] = c * x1 - s * x2;
    }
    if len < 2 * stride + 1 {
        return;
    }
    for i in (0..len - 2 * stride).rev() {
        let x1 = x[i];
        let x2 = x[i + stride];
        x[i + stride] = c * x2 + s * x1;
        x[i] = c * x1 - s * x2;
    }
}

/// Undoes the spreading rotation the encoder applied to `k` pulses.
fn exp_rotation(x: &mut [f32], len: usize, stride: usize, k: usize, spread: u32) {
    const SPREAD_FACTOR: [usize; 3] = [15, 10, 5];
    if 2 * k >= len || spread == SPREAD_NONE {
        return;
    }
    let factor = SPREAD_FACTOR[spread as usize - 1];
    let gain = len as f32 / (len + factor * k) as f32;
    let theta = 0.5 * (gain * gain);
    let c = (0.5 * core::f32::consts::PI * theta).cos();
    let s = (0.5 * core::f32::consts::PI * (1.0 - theta)).cos();
    let mut stride2 = 0usize;
    if len >= 8 * stride {
        stride2 = 1;
        while (stride2 * stride2 + stride2) * stride + (stride >> 2) < len {
            stride2 += 1;
        }
    }
    let len = len / stride;
    for i in 0..stride {
        let xs = &mut x[i * len..(i + 1) * len];
        if stride2 != 0 {
            exp_rotation1(xs, len, stride2, s, c);
        }
        exp_rotation1(xs, len, 1, c, s);
    }
}

fn extract_collapse_mask(iy: &[i32], n: usize, b: usize) -> u32 {
    if b <= 1 {
        return 1;
    }
    let n0 = n / b;
    let mut mask = 0u32;
    for i in 0..b {
        if iy[i * n0..(i + 1) * n0].iter().any(|&v| v != 0) {
            mask |= 1 << i;
        }
    }
    mask
}

/// Decodes `k` pulses into a unit vector of `n` scaled by `gain`.
fn alg_unquant(
    x: &mut [f32],
    n: usize,
    k: usize,
    spread: u32,
    b: usize,
    dec: &mut RangeDecoder,
    gain: f32,
) -> u32 {
    let mut iy = [0i32; MAX_BAND];
    let ryy = decode_pulses(&mut iy, n, k, dec);
    let g = gain / ryy.max(1.0).sqrt();
    for (xi, &v) in x.iter_mut().zip(&iy[..n]) {
        *xi = g * v as f32;
    }
    exp_rotation(x, n, b, k, spread);
    extract_collapse_mask(&iy, n, b)
}

/// Scales `x` to the norm `gain`.
pub fn renormalise_vector(x: &mut [f32], gain: f32) {
    let e = 1e-15f32 + x.iter().map(|v| v * v).sum::<f32>();
    let g = gain / e.sqrt();
    for v in x.iter_mut() {
        *v *= g;
    }
}

// -- reordering ---------------------------------------------------------------

const ORDERY_TABLE: [usize; 30] = [
    1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5,
];

fn deinterleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32]) {
    let n = n0 * stride;
    if hadamard {
        let ordery = &ORDERY_TABLE[stride - 2..];
        for i in 0..stride {
            for j in 0..n0 {
                tmp[ordery[i] * n0 + j] = x[j * stride + i];
            }
        }
    } else {
        for i in 0..stride {
            for j in 0..n0 {
                tmp[i * n0 + j] = x[j * stride + i];
            }
        }
    }
    x[..n].copy_from_slice(&tmp[..n]);
}

fn interleave_hadamard(x: &mut [f32], n0: usize, stride: usize, hadamard: bool, tmp: &mut [f32]) {
    let n = n0 * stride;
    if hadamard {
        let ordery = &ORDERY_TABLE[stride - 2..];
        for i in 0..stride {
            for j in 0..n0 {
                tmp[j * stride + i] = x[ordery[i] * n0 + j];
            }
        }
    } else {
        for i in 0..stride {
            for j in 0..n0 {
                tmp[j * stride + i] = x[i * n0 + j];
            }
        }
    }
    x[..n].copy_from_slice(&tmp[..n]);
}

fn haar1(x: &mut [f32], n0: usize, stride: usize) {
    let n0 = n0 >> 1;
    let s = core::f32::consts::FRAC_1_SQRT_2;
    for i in 0..stride {
        for j in 0..n0 {
            let a = stride * 2 * j + i;
            let b = stride * (2 * j + 1) + i;
            let tmp1 = s * x[a];
            let tmp2 = s * x[b];
            x[a] = tmp1 + tmp2;
            x[b] = tmp1 - tmp2;
        }
    }
}

fn compute_qn(n: i32, b: i32, offset: i32, pulse_cap: i32, stereo: bool) -> i32 {
    const EXP2_TABLE8: [i32; 8] = [16384, 17866, 19483, 21247, 23170, 25267, 27554, 30048];
    let mut n2 = 2 * n - 1;
    if stereo && n == 2 {
        n2 -= 1;
    }
    let mut qb = (b - pulse_cap - (4 << BITRES)).min((b + n2 * offset) / n2);
    qb = qb.min(8 << BITRES);
    if qb < (1 << BITRES >> 1) {
        1
    } else {
        let qn = EXP2_TABLE8[(qb & 0x7) as usize] >> (14 - (qb >> BITRES));
        ((qn + 1) >> 1) << 1
    }
}

fn stereo_merge(x: &mut [f32], y: &mut [f32], mid: f32, n: usize) {
    let mut xp = 0.0f32;
    let mut side = 0.0f32;
    for j in 0..n {
        xp += x[j] * y[j];
        side += y[j] * y[j];
    }
    xp *= mid;
    let mid2 = mid;
    let el = mid2 * mid2 + side - 2.0 * xp;
    let er = mid2 * mid2 + side + 2.0 * xp;
    if er < 6e-4 || el < 6e-4 {
        y[..n].copy_from_slice(&x[..n]);
        return;
    }
    let lgain = 1.0 / el.sqrt();
    let rgain = 1.0 / er.sqrt();
    for j in 0..n {
        let l = mid * x[j];
        let r = y[j];
        x[j] = lgain * (l - r);
        y[j] = rgain * (l + r);
    }
}

// -- one band -----------------------------------------------------------------

/// What every band of a frame shares while its shapes are decoded.
struct Ctx<'a, 'b> {
    dec: &'a mut RangeDecoder<'b>,
    remaining_bits: i32,
    seed: u32,
    spread: u32,
    intensity: usize,
    tf_change: i32,
    band: usize,
    tmp: &'a mut [f32; MAX_BAND],
}

#[inline]
fn band_cache(band: usize, lm: i32) -> &'static [u8] {
    let at = CACHE_INDEX[(lm + 1) as usize * NB_EBANDS + band];
    CACHE_BITS.get(at.max(0) as usize..).unwrap_or(&[0])
}

/// Decodes one band's shape into `x` (and `y` for a stereo pair), folding
/// from `lowband` where no pulse lands, and leaves the shape scaled for the
/// next band's folding in `lowband_out`. Returns its collapse mask.
#[allow(clippy::too_many_arguments)]
fn quant_band(
    ctx: &mut Ctx,
    x: &mut [f32],
    mut y: Option<&mut [f32]>,
    mut n: usize,
    mut b: i32,
    mut blocks: usize,
    mut lowband: Option<&mut [f32]>,
    mut lm: i32,
    mut lowband_out: Option<&mut [f32]>,
    level: u32,
    gain: f32,
    mut fill: u32,
) -> u32 {
    let i = ctx.band;
    let n0 = n;
    let mut n_b = n;
    let b0_in = blocks;
    let mut time_divide = 0;
    let mut recombine = 0;
    let mut inv = false;
    let mid: f32;
    let side: f32;
    let long_blocks = b0_in == 1;
    let mut cm = 0u32;

    n_b /= blocks;
    let mut n_b0 = n_b;
    let stereo = y.is_some();
    let mut split = stereo;
    let mut b0 = b0_in;

    if n == 1 {
        let decode_one = |v: &mut f32, ctx: &mut Ctx| {
            let mut sign = 0;
            if ctx.remaining_bits >= 1 << BITRES {
                sign = ctx.dec.bits(1);
                ctx.remaining_bits -= 1 << BITRES;
            }
            *v = if sign != 0 { -1.0 } else { 1.0 };
        };
        decode_one(&mut x[0], ctx);
        if let Some(y) = y.as_deref_mut() {
            decode_one(&mut y[0], ctx);
        }
        if let Some(out) = lowband_out {
            out[0] = x[0];
        }
        return 1;
    }

    let mut tf_change = ctx.tf_change;
    if !stereo && level == 0 {
        if tf_change > 0 {
            recombine = tf_change;
        }
        for _ in 0..recombine {
            const BIT_INTERLEAVE: [u32; 16] = [0, 1, 1, 1, 2, 3, 3, 3, 2, 3, 3, 3, 2, 3, 3, 3];
            fill =
                BIT_INTERLEAVE[(fill & 0xf) as usize] | (BIT_INTERLEAVE[(fill >> 4) as usize] << 2);
        }
        if let Some(lb) = lowband.as_deref_mut() {
            for k in 0..recombine {
                haar1(lb, n >> k, 1 << k);
            }
        }
        blocks >>= recombine;
        n_b <<= recombine;

        while (n_b & 1) == 0 && tf_change < 0 {
            if let Some(lb) = lowband.as_deref_mut() {
                haar1(lb, n_b, blocks);
            }
            fill |= fill << blocks;
            blocks <<= 1;
            n_b >>= 1;
            time_divide += 1;
            tf_change += 1;
        }
        b0 = blocks;
        n_b0 = n_b;

        if b0 > 1
            && let Some(lb) = lowband.as_deref_mut()
        {
            deinterleave_hadamard(lb, n_b >> recombine, b0 << recombine, long_blocks, ctx.tmp);
        }
    }

    let cache = band_cache(i, lm);
    if !stereo && lm != -1 && b > i32::from(cache[usize::from(cache[0])]) + 12 && n > 2 {
        n >>= 1;
        split = true;
        lm -= 1;
        if blocks == 1 {
            fill = (fill & 1) | (fill << 1);
        }
        blocks = (blocks + 1) >> 1;
    }

    if split {
        let pulse_cap = i32::from(LOG_N[i]) + lm * (1 << BITRES);
        let offset = (pulse_cap >> 1)
            - if stereo && n == 2 {
                QTHETA_OFFSET_TWOPHASE
            } else {
                QTHETA_OFFSET
            };
        let mut qn = compute_qn(n as i32, b, offset, pulse_cap, stereo);
        if stereo && i >= ctx.intensity {
            qn = 1;
        }
        let tell = ctx.dec.tell_frac() as i32;
        let mut itheta: i32 = 0;
        if qn != 1 {
            if stereo && n > 2 {
                let p0 = 3;
                let x0 = qn / 2;
                let ft = (p0 * (x0 + 1) + x0) as u32;
                let fs = ctx.dec.decode(ft) as i32;
                let xv = if fs < (x0 + 1) * p0 {
                    fs / p0
                } else {
                    x0 + 1 + (fs - (x0 + 1) * p0)
                };
                let (fl, fh) = if xv <= x0 {
                    (p0 * xv, p0 * (xv + 1))
                } else {
                    ((xv - 1 - x0) + (x0 + 1) * p0, (xv - x0) + (x0 + 1) * p0)
                };
                ctx.dec.update(fl as u32, fh as u32, ft);
                itheta = xv;
            } else if b0 > 1 || stereo {
                itheta = ctx.dec.uint((qn + 1) as u32) as i32;
            } else {
                let ft = ((qn >> 1) + 1) * ((qn >> 1) + 1);
                let fm = ctx.dec.decode(ft as u32) as i32;
                let (fl, fs);
                if fm < ((qn >> 1) * ((qn >> 1) + 1)) >> 1 {
                    itheta = ((isqrt32(8 * fm as u32 + 1) as i32) - 1) >> 1;
                    fs = itheta + 1;
                    fl = (itheta * (itheta + 1)) >> 1;
                } else {
                    itheta = (2 * (qn + 1) - isqrt32(8 * (ft - fm - 1) as u32 + 1) as i32) >> 1;
                    fs = qn + 1 - itheta;
                    fl = ft - (((qn + 1 - itheta) * (qn + 2 - itheta)) >> 1);
                }
                ctx.dec.update(fl as u32, (fl + fs) as u32, ft as u32);
            }
            itheta = itheta * 16384 / qn;
        } else if stereo {
            inv = if b > 2 << BITRES && ctx.remaining_bits > 2 << BITRES {
                ctx.dec.bit_logp(2)
            } else {
                false
            };
            itheta = 0;
        }
        let qalloc = ctx.dec.tell_frac() as i32 - tell;
        b -= qalloc;

        let orig_fill = fill;
        let (imid, iside, mut delta);
        if itheta == 0 {
            imid = 32767;
            iside = 0;
            fill &= (1 << blocks) - 1;
            delta = -16384;
        } else if itheta == 16384 {
            imid = 0;
            iside = 32767;
            fill &= ((1 << blocks) - 1) << blocks;
            delta = 16384;
        } else {
            imid = bitexact_cos(itheta);
            iside = bitexact_cos(16384 - itheta);
            delta = frac_mul16((n as i32 - 1) << 7, bitexact_log2tan(iside, imid));
        }
        mid = imid as f32 / 32768.0;
        side = iside as f32 / 32768.0;

        if n == 2 && stereo {
            let y = y.as_deref_mut().unwrap_or(&mut []);
            let mut mbits = b;
            let mut sbits = 0;
            if itheta != 0 && itheta != 16384 {
                sbits = 1 << BITRES;
            }
            mbits -= sbits;
            let swap = itheta > 8192;
            ctx.remaining_bits -= qalloc + sbits;
            let mut sign = 0;
            if sbits != 0 {
                sign = ctx.dec.bits(1) as i32;
            }
            let sign = (1 - 2 * sign) as f32;
            let (x2, y2): (&mut [f32], &mut [f32]) = if swap { (y, x) } else { (x, y) };
            cm = quant_band(
                ctx,
                x2,
                None,
                n,
                mbits,
                blocks,
                lowband,
                lm,
                lowband_out,
                level,
                gain,
                orig_fill,
            );
            y2[0] = -sign * x2[1];
            y2[1] = sign * x2[0];
            let (x, y) = if swap { (y2, x2) } else { (x2, y2) };
            x[0] *= mid;
            x[1] *= mid;
            y[0] *= side;
            y[1] *= side;
            let tmp = x[0];
            x[0] = tmp - y[0];
            y[0] += tmp;
            let tmp = x[1];
            x[1] = tmp - y[1];
            y[1] += tmp;
            // A stereo pair of two is merged here, not below.
            if inv {
                for v in y.iter_mut().take(n) {
                    *v = -*v;
                }
            }
            return cm;
        }

        if b0 > 1 && !stereo && (itheta & 0x3fff) != 0 {
            if itheta > 8192 {
                delta -= delta >> (4 - lm);
            } else {
                delta = (delta + ((n as i32) << BITRES >> (5 - lm))).min(0);
            }
        }
        let mut mbits = b.min((b - delta) / 2).max(0);
        let mut sbits = b - mbits;
        ctx.remaining_bits -= qalloc;

        let next_level = if stereo { level } else { level + 1 };
        let mut rebalance = ctx.remaining_bits;
        let side_shift = if stereo { 0 } else { b0 >> 1 };
        let mid_gain = if stereo { 1.0 } else { gain * mid };
        let side_gain = gain * side;

        // The two halves: X and Y of a stereo pair, or the two halves of a
        // mono band split in two.
        let (xm, ys): (&mut [f32], &mut [f32]) = match y {
            Some(y) => (&mut x[..], y),
            None => x.split_at_mut(n),
        };
        let (lb_mid, lb_side): (Option<&mut [f32]>, Option<&mut [f32]>) = match lowband {
            Some(lb) if !stereo => {
                let (a, b) = lb.split_at_mut(n.min(lb.len()));
                (Some(a), Some(b))
            }
            other => (other, None),
        };
        let lowband_out1 = if stereo { lowband_out.take() } else { None };

        if mbits >= sbits {
            cm = quant_band(
                ctx,
                xm,
                None,
                n,
                mbits,
                blocks,
                lb_mid,
                lm,
                lowband_out1,
                next_level,
                mid_gain,
                fill,
            );
            rebalance = mbits - (rebalance - ctx.remaining_bits);
            if rebalance > 3 << BITRES && itheta != 0 {
                sbits += rebalance - (3 << BITRES);
            }
            cm |= quant_band(
                ctx,
                ys,
                None,
                n,
                sbits,
                blocks,
                lb_side,
                lm,
                None,
                next_level,
                side_gain,
                fill >> blocks,
            ) << side_shift;
        } else {
            cm = quant_band(
                ctx,
                ys,
                None,
                n,
                sbits,
                blocks,
                lb_side,
                lm,
                None,
                next_level,
                side_gain,
                fill >> blocks,
            ) << side_shift;
            rebalance = sbits - (rebalance - ctx.remaining_bits);
            if rebalance > 3 << BITRES && itheta != 16384 {
                mbits += rebalance - (3 << BITRES);
            }
            cm |= quant_band(
                ctx,
                xm,
                None,
                n,
                mbits,
                blocks,
                lb_mid,
                lm,
                lowband_out1,
                next_level,
                mid_gain,
                fill,
            );
        }
        if stereo {
            if n != 2 {
                stereo_merge(xm, ys, mid, n);
            }
            if inv {
                for v in ys.iter_mut().take(n) {
                    *v = -*v;
                }
            }
            return cm;
        }
    } else {
        let mut q = bits2pulses(i, lm, b);
        let mut curr_bits = pulses2bits(i, lm, q);
        ctx.remaining_bits -= curr_bits;
        while ctx.remaining_bits < 0 && q > 0 {
            ctx.remaining_bits += curr_bits;
            q -= 1;
            curr_bits = pulses2bits(i, lm, q);
            ctx.remaining_bits -= curr_bits;
        }
        if q != 0 {
            let k = get_pulses(q) as usize;
            cm = alg_unquant(&mut x[..n], n, k, ctx.spread, blocks, ctx.dec, gain);
        } else {
            let cm_mask = ((1u64 << blocks) - 1) as u32;
            fill &= cm_mask;
            if fill == 0 {
                x[..n].fill(0.0);
            } else {
                match lowband.as_deref() {
                    None => {
                        for v in x[..n].iter_mut() {
                            ctx.seed = lcg_rand(ctx.seed);
                            *v = ((ctx.seed as i32) >> 20) as f32;
                        }
                        cm = cm_mask;
                    }
                    Some(lb) => {
                        for (v, &l) in x[..n].iter_mut().zip(lb) {
                            ctx.seed = lcg_rand(ctx.seed);
                            let tmp = if ctx.seed & 0x8000 != 0 {
                                1.0 / 256.0
                            } else {
                                -1.0 / 256.0
                            };
                            *v = l + tmp;
                        }
                        cm = fill;
                    }
                }
                renormalise_vector(&mut x[..n], gain);
            }
        }
    }

    if level == 0 && !stereo {
        if b0 > 1 {
            interleave_hadamard(x, n_b >> recombine, b0 << recombine, long_blocks, ctx.tmp);
        }
        n_b = n_b0;
        blocks = b0;
        for _ in 0..time_divide {
            blocks >>= 1;
            n_b <<= 1;
            cm |= cm >> blocks;
            haar1(x, n_b, blocks);
        }
        for k in 0..recombine {
            const BIT_DEINTERLEAVE: [u32; 16] = [
                0x00, 0x03, 0x0C, 0x0F, 0x30, 0x33, 0x3C, 0x3F, 0xC0, 0xC3, 0xCC, 0xCF, 0xF0, 0xF3,
                0xFC, 0xFF,
            ];
            cm = BIT_DEINTERLEAVE[(cm & 0xf) as usize];
            haar1(x, n0 >> k, 1 << k);
        }
        blocks <<= recombine;
        if let Some(out) = lowband_out {
            let s = (n0 as f32).sqrt();
            for (o, &v) in out[..n0].iter_mut().zip(&x[..n0]) {
                *o = s * v;
            }
        }
        cm &= ((1u64 << blocks) - 1) as u32;
    }
    cm
}

/// The per-frame buffers the band decode works in.
pub struct BandScratch {
    norm: [f32; 2 * 8 * 100],
    lowband: [f32; MAX_BAND],
    tmp: [f32; MAX_BAND],
}

impl BandScratch {
    pub fn new() -> BandScratch {
        BandScratch {
            norm: [0.0; 2 * 8 * 100],
            lowband: [0.0; MAX_BAND],
            tmp: [0.0; MAX_BAND],
        }
    }
}

/// What the band decode reads from the rest of the frame.
pub struct BandParams<'p> {
    pub start: usize,
    pub end: usize,
    pub pulses: &'p [i32; NB_EBANDS],
    pub short_blocks: bool,
    pub spread: u32,
    pub dual_stereo: bool,
    pub intensity: usize,
    pub tf_res: &'p [i32; NB_EBANDS],
    pub total_bits: i32,
    pub balance: i32,
    pub lm: i32,
    pub coded_bands: usize,
}

/// Decodes every band's shape into `x` (and `y` for stereo), each `n`
/// values a channel, filling `collapse` with the masks the anti-collapse
/// reads. `seed` runs on across frames.
pub fn quant_all_bands(
    p: &BandParams,
    x_all: &mut [f32],
    mut y_all: Option<&mut [f32]>,
    collapse: &mut [u8; 2 * NB_EBANDS],
    dec: &mut RangeDecoder,
    seed: &mut u32,
    s: &mut BandScratch,
) {
    let m = 1usize << p.lm;
    let c = if y_all.is_some() { 2 } else { 1 };
    let blocks = if p.short_blocks { m } else { 1 };
    let eb = |j: usize| m * EBANDS[j] as usize;
    let norm_len = eb(NB_EBANDS);
    let (norm, norm2) = s.norm.split_at_mut(norm_len.min(8 * 100));
    let mut lowband_offset = 0usize;
    let mut update_lowband = true;
    let mut balance = p.balance;
    let mut dual_stereo = p.dual_stereo;
    let mut ctx = Ctx {
        dec,
        remaining_bits: 0,
        seed: *seed,
        spread: p.spread,
        intensity: p.intensity,
        tf_change: 0,
        band: 0,
        tmp: &mut s.tmp,
    };
    for i in p.start..p.end {
        let n = eb(i + 1) - eb(i);
        let tell = ctx.dec.tell_frac() as i32;
        if i != p.start {
            balance -= tell;
        }
        ctx.remaining_bits = p.total_bits - tell - 1;
        let b = if i < p.coded_bands {
            let curr_balance = balance / (p.coded_bands as i32 - i as i32).min(3);
            0.max(16383.min((ctx.remaining_bits + 1).min(p.pulses[i] + curr_balance)))
        } else {
            0
        };
        if (eb(i) as isize - n as isize >= eb(p.start) as isize || i == p.start + 1)
            && (update_lowband || lowband_offset == 0)
        {
            lowband_offset = i;
        }
        if i == p.start + 1 {
            // The first band may be narrower than the second: repeat enough
            // of it to fold the second from.
            let n1 = eb(p.start + 1) - eb(p.start);
            let n2 = eb(p.start + 2) - eb(p.start + 1);
            let off = eb(p.start);
            if n2 > n1 {
                norm.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                if c == 2 {
                    norm2.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                }
            }
        }
        ctx.tf_change = p.tf_res[i];
        ctx.band = i;

        let mut effective_lowband: Option<usize> = None;
        let (mut x_cm, mut y_cm);
        if lowband_offset != 0 && (p.spread != SPREAD_AGGRESSIVE || blocks > 1 || ctx.tf_change < 0)
        {
            let el = eb(p.start).max(eb(lowband_offset).saturating_sub(n));
            effective_lowband = Some(el);
            let mut fold_start = lowband_offset;
            loop {
                fold_start -= 1;
                if eb(fold_start) <= el {
                    break;
                }
            }
            let mut fold_end = lowband_offset - 1;
            loop {
                fold_end += 1;
                if !(fold_end < i && eb(fold_end) < el + n) {
                    break;
                }
            }
            x_cm = 0u32;
            y_cm = 0u32;
            let mut fold_i = fold_start;
            loop {
                x_cm |= u32::from(collapse[fold_i * c]);
                y_cm |= u32::from(collapse[fold_i * c + c - 1]);
                fold_i += 1;
                if fold_i >= fold_end {
                    break;
                }
            }
        } else {
            x_cm = ((1u64 << blocks) - 1) as u32;
            y_cm = x_cm;
        }

        if dual_stereo && i == p.intensity {
            dual_stereo = false;
            for j in eb(p.start)..eb(i) {
                norm[j] = 0.5 * (norm[j] + norm2[j]);
            }
        }

        let x = &mut x_all[eb(i)..eb(i) + n];
        let out_at = eb(i);
        if dual_stereo {
            let y = match y_all.as_deref_mut() {
                Some(y) => &mut y[eb(i)..eb(i) + n],
                None => &mut [],
            };
            let lb = effective_lowband.map(|el| {
                s.lowband[..n].copy_from_slice(&norm[el..el + n]);
                &mut s.lowband[..n]
            });
            x_cm = quant_band(
                &mut ctx,
                x,
                None,
                n,
                b / 2,
                blocks,
                lb,
                p.lm,
                Some(&mut norm[out_at..out_at + n]),
                0,
                1.0,
                x_cm,
            );
            let lb = effective_lowband.map(|el| {
                s.lowband[..n].copy_from_slice(&norm2[el..el + n]);
                &mut s.lowband[..n]
            });
            y_cm = quant_band(
                &mut ctx,
                y,
                None,
                n,
                b / 2,
                blocks,
                lb,
                p.lm,
                Some(&mut norm2[out_at..out_at + n]),
                0,
                1.0,
                y_cm,
            );
        } else {
            let y = y_all.as_deref_mut().map(|y| &mut y[eb(i)..eb(i) + n]);
            let lb = effective_lowband.map(|el| {
                s.lowband[..n].copy_from_slice(&norm[el..el + n]);
                &mut s.lowband[..n]
            });
            x_cm = quant_band(
                &mut ctx,
                x,
                y,
                n,
                b,
                blocks,
                lb,
                p.lm,
                Some(&mut norm[out_at..out_at + n]),
                0,
                1.0,
                x_cm | y_cm,
            );
            y_cm = x_cm;
        }
        collapse[i * c] = x_cm as u8;
        collapse[i * c + c - 1] = y_cm as u8;
        balance += p.pulses[i] + tell;
        update_lowband = b > (n as i32) << BITRES;
    }
    *seed = ctx.seed;
}

/// Fills the short blocks of a transient frame that received no pulse with
/// noise at about the energy they lost.
#[allow(clippy::too_many_arguments)]
pub fn anti_collapse(
    x_all: &mut [f32],
    collapse: &[u8; 2 * NB_EBANDS],
    lm: i32,
    c: usize,
    size: usize,
    start: usize,
    end: usize,
    log_e: &[f32; 2 * NB_EBANDS],
    prev1: &[f32; 2 * NB_EBANDS],
    prev2: &[f32; 2 * NB_EBANDS],
    pulses: &[i32; NB_EBANDS],
    mut seed: u32,
) {
    for i in start..end {
        let n0 = (EBANDS[i + 1] - EBANDS[i]) as usize;
        let depth = (1 + pulses[i]) / ((n0 as i32) << lm);
        let thresh = 0.5 * (-0.125 * depth as f32).exp2();
        let sqrt_1 = 1.0 / ((n0 << lm) as f32).sqrt();
        for ch in 0..c {
            let mut p1 = prev1[ch * NB_EBANDS + i];
            let mut p2 = prev2[ch * NB_EBANDS + i];
            if c == 1 {
                p1 = p1.max(prev1[NB_EBANDS + i]);
                p2 = p2.max(prev2[NB_EBANDS + i]);
            }
            let ediff = (log_e[ch * NB_EBANDS + i] - p1.min(p2)).max(0.0);
            let mut r = 2.0 * (-ediff).exp2();
            if lm == 3 {
                r *= core::f32::consts::SQRT_2;
            }
            r = thresh.min(r);
            r *= sqrt_1;
            let base = ch * size + ((EBANDS[i] as usize) << lm);
            let x = &mut x_all[base..base + (n0 << lm)];
            let mut renormalize = false;
            for k in 0..1usize << lm {
                if u32::from(collapse[i * c + ch]) & (1 << k) == 0 {
                    for j in 0..n0 {
                        seed = lcg_rand(seed);
                        x[(j << lm) + k] = if seed & 0x8000 != 0 { r } else { -r };
                    }
                    renormalize = true;
                }
            }
            if renormalize {
                renormalise_vector(x, 1.0);
            }
        }
    }
}
