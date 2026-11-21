//! The inverse MDCT CELT synthesises with: an N/4-point complex FFT between
//! a pre- and post-rotation, then the windowed mirror that the overlap-add
//! cancels the time-domain aliasing with.

use alloc::vec::Vec;

use super::tables::WINDOW;

/// The longest transform, 20 ms at 48 kHz, in coefficients times two.
const MAX_N: usize = 1920;
/// The window's overlap.
pub const OVERLAP: usize = 120;

#[derive(Clone, Copy, Default)]
struct Cpx {
    r: f32,
    i: f32,
}

impl Cpx {
    #[inline]
    fn mul(self, o: Cpx) -> Cpx {
        Cpx {
            r: self.r * o.r - self.i * o.i,
            i: self.r * o.i + self.i * o.r,
        }
    }
    #[inline]
    fn add(self, o: Cpx) -> Cpx {
        Cpx {
            r: self.r + o.r,
            i: self.i + o.i,
        }
    }
    #[inline]
    fn sub(self, o: Cpx) -> Cpx {
        Cpx {
            r: self.r - o.r,
            i: self.i - o.i,
        }
    }
}

/// An unscaled inverse FFT of one size, mixed radix 2, 3, 4 and 5.
struct Fft {
    n: usize,
    /// `(radix, span)` per stage, outermost first.
    stages: Vec<(usize, usize)>,
    /// `e^{2 pi i k / n}`.
    twiddles: Vec<Cpx>,
}

impl Fft {
    fn new(n: usize) -> Fft {
        let mut stages = Vec::new();
        let mut rest = n;
        for p in [4usize, 2, 3, 5] {
            while rest.is_multiple_of(p) && rest > 1 {
                rest /= p;
                stages.push(p);
            }
        }
        debug_assert_eq!(rest, 1);
        let mut span = n;
        let stages = stages
            .into_iter()
            .map(|p| {
                span /= p;
                (p, span)
            })
            .collect();
        let twiddles = (0..n)
            .map(|k| {
                let a = 2.0 * core::f64::consts::PI * k as f64 / n as f64;
                Cpx {
                    r: a.cos() as f32,
                    i: a.sin() as f32,
                }
            })
            .collect();
        Fft {
            n,
            stages,
            twiddles,
        }
    }

    /// `out[k] = sum in[j] e^{2 pi i jk/n}`.
    fn inverse(&self, input: &[Cpx], out: &mut [Cpx]) {
        self.work(out, 0, input, 0, 1, 0);
    }

    fn work(
        &self,
        out: &mut [Cpx],
        at: usize,
        input: &[Cpx],
        from: usize,
        fstride: usize,
        s: usize,
    ) {
        let (p, m) = self.stages[s];
        if m == 1 {
            for j in 0..p {
                out[at + j] = input[from + j * fstride];
            }
        } else {
            for j in 0..p {
                self.work(
                    out,
                    at + j * m,
                    input,
                    from + j * fstride,
                    fstride * p,
                    s + 1,
                );
            }
        }
        let tw = &self.twiddles;
        let n = self.n;
        let f = &mut out[at..at + p * m];
        match p {
            2 => {
                for u in 0..m {
                    let a = f[u];
                    let b = f[u + m].mul(tw[u * fstride]);
                    f[u] = a.add(b);
                    f[u + m] = a.sub(b);
                }
            }
            4 => {
                for u in 0..m {
                    let t0 = f[u];
                    let t1 = f[u + m].mul(tw[u * fstride]);
                    let t2 = f[u + 2 * m].mul(tw[2 * u * fstride]);
                    let t3 = f[u + 3 * m].mul(tw[3 * u * fstride]);
                    let s02 = t0.add(t2);
                    let d02 = t0.sub(t2);
                    let s13 = t1.add(t3);
                    let d13 = t1.sub(t3);
                    // i * d13
                    let id13 = Cpx {
                        r: -d13.i,
                        i: d13.r,
                    };
                    f[u] = s02.add(s13);
                    f[u + m] = d02.add(id13);
                    f[u + 2 * m] = s02.sub(s13);
                    f[u + 3 * m] = d02.sub(id13);
                }
            }
            _ => {
                let mut t = [Cpx::default(); 5];
                for u in 0..m {
                    for (q, slot) in t.iter_mut().enumerate().take(p) {
                        *slot = f[u + q * m].mul(tw[(q * u * fstride) % n]);
                    }
                    for k in 0..p {
                        let mut acc = t[0];
                        for (q, &v) in t.iter().enumerate().take(p).skip(1) {
                            acc = acc.add(v.mul(tw[((q * k) % p) * m * fstride]));
                        }
                        f[u + k * m] = acc;
                    }
                }
            }
        }
    }
}

/// The transforms of every frame size, shared by every decoder.
pub struct Mdct {
    /// `cos(2 pi i / 1920)` for `i` in `0..=480`.
    trig: Vec<f32>,
    /// Sizes 480, 240, 120 and 60, by shift.
    ffts: [Fft; 4],
}

/// The scratch one backward transform uses, owned by a decoder.
pub struct MdctScratch {
    f: [Cpx; MAX_N / 4],
    f2: [Cpx; MAX_N / 4],
}

impl MdctScratch {
    pub fn new() -> MdctScratch {
        MdctScratch {
            f: [Cpx::default(); MAX_N / 4],
            f2: [Cpx::default(); MAX_N / 4],
        }
    }
}

impl Mdct {
    pub fn new() -> Mdct {
        let n4 = MAX_N / 4;
        let trig = (0..=n4)
            .map(|i| (2.0 * core::f64::consts::PI * i as f64 / MAX_N as f64).cos() as f32)
            .collect();
        Mdct {
            trig,
            ffts: [Fft::new(480), Fft::new(240), Fft::new(120), Fft::new(60)],
        }
    }

    /// One inverse transform of `n2 = 960 >> shift` coefficients read from
    /// `input` every `stride`th value, adding the windowed overlap into
    /// `out[..OVERLAP]` and writing `out[OVERLAP..n2 + OVERLAP]`.
    pub fn backward(
        &self,
        input: &[f32],
        stride: usize,
        out: &mut [f32],
        shift: usize,
        s: &mut MdctScratch,
    ) {
        let n = MAX_N >> shift;
        let n2 = n >> 1;
        let n4 = n >> 2;
        let t = &self.trig;
        let sine = (2.0 * core::f32::consts::PI * 0.125) / n as f32;
        let overlap = OVERLAP;

        // Pre-rotate.
        for i in 0..n4 {
            let x1 = input[2 * stride * i];
            let x2 = input[stride * (n2 - 1) - 2 * stride * i];
            let ti = t[i << shift];
            let tn = t[(n4 - i) << shift];
            let yr = -x2 * ti + x1 * tn;
            let yi = -x2 * tn - x1 * ti;
            s.f2[i] = Cpx {
                r: yr - yi * sine,
                i: yi + yr * sine,
            };
        }

        self.ffts[shift].inverse(&s.f2[..n4], &mut s.f[..n4]);

        // Post-rotate.
        for i in 0..n4 {
            let Cpx { r: re, i: im } = s.f[i];
            let ti = t[i << shift];
            let tn = t[(n4 - i) << shift];
            let yr = re * ti - im * tn;
            let yi = im * ti + re * tn;
            s.f[i] = Cpx {
                r: yr - yi * sine,
                i: yi + yr * sine,
            };
        }

        // De-shuffle: as reals, f2[2i] = -f[2i] and f2[2i + 1] = f[n2 - 1 - 2i].
        for i in 0..n4 {
            s.f2[i] = Cpx {
                r: -s.f[i].r,
                i: s.f[n4 - 1 - i].i,
            };
        }
        let f2 = &s.f2;
        let real = |k: usize| {
            let c = f2[k >> 1];
            if k & 1 == 0 { c.r } else { c.i }
        };

        // Mirror on both sides, relative to `base`.
        let base = -((n2 as isize - overlap as isize) >> 1);
        let at = |k: isize| (base + k) as usize;
        let half = overlap / 2;
        {
            let mut fp1 = n4 as isize - 1;
            let mut xp1 = n2 as isize - 1;
            let mut yp1 = (n4 - half) as isize;
            for _ in 0..n4 - half {
                out[at(xp1)] = real(fp1 as usize);
                xp1 -= 1;
                fp1 -= 1;
            }
            for w in 0..half {
                let x1 = real(fp1 as usize);
                fp1 -= 1;
                out[at(yp1)] += -WINDOW[w] * x1;
                out[at(xp1)] += WINDOW[overlap - 1 - w] * x1;
                yp1 += 1;
                xp1 -= 1;
            }
        }
        {
            let mut fp2 = n4;
            let mut xp2 = n2 as isize;
            let mut yp2 = (n - 1 - (n4 - half)) as isize;
            for _ in 0..n4 - half {
                out[at(xp2)] = real(fp2);
                xp2 += 1;
                fp2 += 1;
            }
            for w in 0..half {
                let x2 = real(fp2);
                fp2 += 1;
                out[at(yp2)] = WINDOW[w] * x2;
                out[at(xp2)] = WINDOW[overlap - 1 - w] * x2;
                yp2 -= 1;
                xp2 += 1;
            }
        }
    }
}
