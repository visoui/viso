//! The range decoder every Opus layer reads its symbols with, plus the raw
//! bits CELT packs from the end of the frame backwards.
//!
//! Reading past the end of the buffer yields zeros, as the format requires;
//! nothing here can panic on any input.

const SYM_BITS: u32 = 8;
const CODE_BITS: u32 = 32;
const SYM_MAX: u32 = (1 << SYM_BITS) - 1;
const CODE_TOP: u32 = 1 << (CODE_BITS - 1);
const CODE_BOT: u32 = CODE_TOP >> SYM_BITS;
const CODE_EXTRA: u32 = (CODE_BITS - 2) % SYM_BITS + 1;
const WINDOW_BITS: u32 = 32;
const UINT_BITS: u32 = 8;
/// Fractional bits of [`RangeDecoder::tell_frac`].
pub const BITRES: u32 = 3;

/// The bits needed to hold `v`: 0 for 0.
#[inline]
pub fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}

/// A range decoder over one frame's bytes.
#[derive(Clone)]
pub struct RangeDecoder<'a> {
    buf: &'a [u8],
    /// The bytes it may read: the frame, less any redundant tail.
    storage: usize,
    end_offs: usize,
    end_window: u32,
    nend_bits: u32,
    nbits_total: i32,
    offs: usize,
    rng: u32,
    val: u32,
    ext: u32,
    rem: u32,
}

impl<'a> RangeDecoder<'a> {
    pub fn new(buf: &'a [u8]) -> RangeDecoder<'a> {
        let mut d = RangeDecoder {
            buf,
            storage: buf.len(),
            end_offs: 0,
            end_window: 0,
            nend_bits: 0,
            nbits_total: (CODE_BITS + 1 - ((CODE_BITS - CODE_EXTRA) / SYM_BITS) * SYM_BITS) as i32,
            offs: 0,
            rng: 1 << CODE_EXTRA,
            val: 0,
            ext: 0,
            rem: 0,
        };
        d.rem = d.read_byte();
        d.val = d.rng - 1 - (d.rem >> (SYM_BITS - CODE_EXTRA));
        d.normalize();
        d
    }

    /// The bytes it reads, the frame's whole length to start with.
    pub fn storage(&self) -> usize {
        self.storage
    }

    /// Stops it reading the last `bytes` of the frame, which hold another
    /// coder's data.
    pub fn shrink(&mut self, bytes: usize) {
        self.storage = self.storage.saturating_sub(bytes);
    }

    /// Makes [`tell`](Self::tell) report `bits`, as if every bit up to there
    /// had been read.
    pub fn skip_to(&mut self, bits: i32) {
        self.nbits_total += bits - self.tell();
    }

    /// The final range, which an encoder reports to check a decode against.
    pub fn range(&self) -> u32 {
        self.rng
    }

    #[inline]
    fn read_byte(&mut self) -> u32 {
        if self.offs < self.storage {
            let b = self.buf[self.offs];
            self.offs += 1;
            u32::from(b)
        } else {
            0
        }
    }

    #[inline]
    fn read_byte_from_end(&mut self) -> u32 {
        if self.end_offs < self.storage {
            self.end_offs += 1;
            u32::from(self.buf[self.storage - self.end_offs])
        } else {
            0
        }
    }

    #[inline]
    fn normalize(&mut self) {
        while self.rng <= CODE_BOT {
            self.nbits_total += SYM_BITS as i32;
            self.rng <<= SYM_BITS;
            let mut sym = self.rem;
            self.rem = self.read_byte();
            sym = ((sym << SYM_BITS) | self.rem) >> (SYM_BITS - CODE_EXTRA);
            self.val = ((self.val << SYM_BITS).wrapping_add(SYM_MAX & !sym)) & (CODE_TOP - 1);
        }
    }

    /// The cumulative frequency of the next symbol out of `ft`; to be
    /// followed by [`update`](Self::update).
    #[inline]
    pub fn decode(&mut self, ft: u32) -> u32 {
        self.ext = self.rng / ft;
        let s = self.val / self.ext;
        ft - (s + 1).min(ft)
    }

    /// [`decode`](Self::decode) with a total of `1 << bits`.
    #[inline]
    pub fn decode_bin(&mut self, bits: u32) -> u32 {
        self.ext = self.rng >> bits;
        let s = self.val / self.ext;
        (1u32 << bits) - (s + 1).min(1u32 << bits)
    }

    /// Consumes the symbol spanning `[fl, fh)` out of `ft`.
    #[inline]
    pub fn update(&mut self, fl: u32, fh: u32, ft: u32) {
        let s = self.ext.wrapping_mul(ft - fh);
        self.val = self.val.wrapping_sub(s);
        self.rng = if fl > 0 {
            self.ext.wrapping_mul(fh - fl)
        } else {
            self.rng.wrapping_sub(s)
        };
        self.normalize();
    }

    /// One bit whose chance of being set is `1 / (1 << logp)`.
    #[inline]
    pub fn bit_logp(&mut self, logp: u32) -> bool {
        let r = self.rng;
        let d = self.val;
        let s = r >> logp;
        let ret = d < s;
        if !ret {
            self.val = d - s;
        }
        self.rng = if ret { s } else { r - s };
        self.normalize();
        ret
    }

    /// A symbol from an inverse cumulative table with `1 << ftb` in total.
    /// The table ends in 0.
    #[inline]
    pub fn icdf(&mut self, icdf: &[u8], ftb: u32) -> usize {
        let mut s = self.rng;
        let d = self.val;
        let r = s >> ftb;
        let mut ret = 0usize;
        let mut t;
        loop {
            t = s;
            s = r.wrapping_mul(u32::from(icdf.get(ret).copied().unwrap_or(0)));
            if d >= s {
                break;
            }
            ret += 1;
        }
        self.val = d - s;
        self.rng = t - s;
        self.normalize();
        ret
    }

    /// A value uniform in `[0, ft)`, `ft` at least 2.
    pub fn uint(&mut self, ft: u32) -> u32 {
        let ft = ft.max(2) - 1;
        let ftb = ilog(ft);
        if ftb > UINT_BITS {
            let ftb = ftb - UINT_BITS;
            let top = (ft >> ftb) + 1;
            let s = self.decode(top);
            self.update(s, s + 1, top);
            // A value past `ft` is out of range; it decodes as `ft`.
            ((s << ftb) | self.bits(ftb)).min(ft)
        } else {
            let ft = ft + 1;
            let s = self.decode(ft);
            self.update(s, s + 1, ft);
            s
        }
    }

    /// `bits` raw bits, at most 25, read from the end of the frame.
    pub fn bits(&mut self, bits: u32) -> u32 {
        let mut window = self.end_window;
        let mut available = self.nend_bits;
        if available < bits {
            loop {
                window |= self.read_byte_from_end() << available;
                available += SYM_BITS;
                if available > WINDOW_BITS - SYM_BITS {
                    break;
                }
            }
        }
        let ret = window & ((1u32 << bits) - 1);
        window = window.checked_shr(bits).unwrap_or(0);
        available -= bits;
        self.end_window = window;
        self.nend_bits = available;
        self.nbits_total += bits as i32;
        ret
    }

    /// The whole bits read so far, rounded up.
    #[inline]
    pub fn tell(&self) -> i32 {
        self.nbits_total - ilog(self.rng) as i32
    }

    /// The bits read so far in eighths of a bit, rounded up.
    pub fn tell_frac(&self) -> u32 {
        let nbits = (self.nbits_total as u32) << BITRES;
        let mut l = ilog(self.rng);
        let mut r = self.rng >> (l - 16);
        for _ in 0..BITRES {
            r = (r * r) >> 15;
            let b = r >> 16;
            l = (l << 1) | b;
            r >>= b;
        }
        nbits.wrapping_sub(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// A range encoder, the decoder's mirror, for round trips.
    struct Encoder {
        buf: Vec<u8>,
        end: Vec<u8>,
        rng: u32,
        val: u32,
        rem: i32,
        ext: u32,
        end_window: u32,
        nend_bits: u32,
    }

    impl Encoder {
        fn new() -> Encoder {
            Encoder {
                buf: Vec::new(),
                end: Vec::new(),
                rng: CODE_TOP,
                val: 0,
                rem: -1,
                ext: 0,
                end_window: 0,
                nend_bits: 0,
            }
        }

        fn carry_out(&mut self, c: u32) {
            if c != SYM_MAX {
                let carry = c >> SYM_BITS;
                if self.rem >= 0 {
                    self.buf.push((self.rem as u32 + carry) as u8);
                }
                for _ in 0..self.ext {
                    self.buf.push(((SYM_MAX + carry) & SYM_MAX) as u8);
                }
                self.ext = 0;
                self.rem = (c & SYM_MAX) as i32;
            } else {
                self.ext += 1;
            }
        }

        fn normalize(&mut self) {
            while self.rng <= CODE_BOT {
                self.carry_out(self.val >> (CODE_BITS - SYM_BITS - 1));
                self.val = (self.val << SYM_BITS) & (CODE_TOP - 1);
                self.rng <<= SYM_BITS;
            }
        }

        fn encode(&mut self, fl: u32, fh: u32, ft: u32) {
            let r = self.rng / ft;
            if fl > 0 {
                self.val += self.rng - r * (ft - fl);
                self.rng = r * (fh - fl);
            } else {
                self.rng -= r * (ft - fh);
            }
            self.normalize();
        }

        fn bit_logp(&mut self, bit: bool, logp: u32) {
            let r = self.rng;
            let s = r >> logp;
            let r = r - s;
            if bit {
                self.val += r;
            }
            self.rng = if bit { s } else { r };
            self.normalize();
        }

        fn icdf(&mut self, s: usize, icdf: &[u8], ftb: u32) {
            let r = self.rng >> ftb;
            if s > 0 {
                self.val += self.rng - r * u32::from(icdf[s - 1]);
                self.rng = r * u32::from(icdf[s - 1] - icdf[s]);
            } else {
                self.rng -= r * u32::from(icdf[s]);
            }
            self.normalize();
        }

        fn bits(&mut self, v: u32, bits: u32) {
            let mut window = self.end_window;
            let mut used = self.nend_bits;
            if used + bits > WINDOW_BITS {
                while used >= SYM_BITS {
                    self.end.push((window & SYM_MAX) as u8);
                    window >>= SYM_BITS;
                    used -= SYM_BITS;
                }
            }
            window |= v << used;
            used += bits;
            self.end_window = window;
            self.nend_bits = used;
        }

        fn uint(&mut self, v: u32, ft: u32) {
            let ft = ft - 1;
            let ftb = ilog(ft);
            if ftb > UINT_BITS {
                let ftb = ftb - UINT_BITS;
                let top = (ft >> ftb) + 1;
                let s = v >> ftb;
                self.encode(s, s + 1, top);
                self.bits(v & ((1 << ftb) - 1), ftb);
            } else {
                self.encode(v, v + 1, ft + 1);
            }
        }

        /// The frame, `len` bytes: range-coded bytes at the front, raw bits
        /// at the back.
        fn finish(mut self, len: usize) -> Vec<u8> {
            let mut l = CODE_BITS - ilog(self.rng);
            let mut msk = (CODE_TOP - 1) >> l;
            let mut end = (self.val + msk) & !msk;
            if (end | msk) >= self.val + self.rng {
                l += 1;
                msk >>= 1;
                end = (self.val + msk) & !msk;
            }
            while l > 0 {
                self.carry_out(end >> (CODE_BITS - SYM_BITS - 1));
                end = (end << SYM_BITS) & (CODE_TOP - 1);
                l = l.saturating_sub(SYM_BITS);
            }
            if self.rem >= 0 || self.ext > 0 {
                self.carry_out(0);
            }
            let mut window = self.end_window;
            let mut used = self.nend_bits;
            while used > 0 {
                self.end.push((window & SYM_MAX) as u8);
                window >>= SYM_BITS;
                used = used.saturating_sub(SYM_BITS);
            }
            let mut out = self.buf;
            assert!(out.len() + self.end.len() <= len, "frame too small");
            out.resize(len - self.end.len(), 0);
            out.extend(self.end.iter().rev());
            out
        }
    }

    /// A deterministic generator.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as u32
        }
    }

    const ICDF: [u8; 5] = [200, 120, 40, 7, 0];

    /// What the reference encoder writes for the symbols decoded below.
    const KNOWN: [u8; 32] = [
        0xd6, 0x2c, 0xef, 0xe9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0x02, 0xd8,
    ];

    #[test]
    fn the_reference_encoders_bytes_decode_to_its_symbols() {
        let mut d = RangeDecoder::new(&KNOWN);
        assert!(d.bit_logp(1));
        assert!(!d.bit_logp(3));
        assert_eq!(d.icdf(&ICDF, 8), 2);
        let s = d.decode(7);
        assert_eq!(s, 5);
        d.update(s, s + 1, 7);
        assert_eq!(d.uint(3000), 1000);
        assert_eq!(d.bits(6), 0x2d);
        assert!(d.bit_logp(15));
        assert_eq!(d.uint(5), 3);
        // The encoder's count after its last symbol.
        assert_eq!((d.tell(), d.tell_frac()), (42, 333));
    }

    #[test]
    fn the_mirror_encoder_writes_what_the_reference_does() {
        let mut e = Encoder::new();
        e.bit_logp(true, 1);
        e.bit_logp(false, 3);
        e.icdf(2, &ICDF, 8);
        e.encode(5, 6, 7);
        e.uint(1000, 3000);
        e.bits(0x2d, 6);
        e.bit_logp(true, 15);
        e.uint(3, 5);
        assert_eq!(e.finish(32), KNOWN);
    }

    #[test]
    fn an_empty_frame_reads_as_zeros() {
        let mut d = RangeDecoder::new(&[]);
        assert_eq!(d.tell(), 1);
        assert_eq!(d.tell_frac(), 8);
        assert!(!d.bit_logp(1));
        assert_eq!(d.bits(8), 0);
        assert!(d.uint(1000) < 1000);
    }

    #[test]
    fn random_symbols_round_trip() {
        for seed in 0..20u64 {
            let mut rng = Lcg(seed);
            let mut ops = Vec::new();
            let mut e = Encoder::new();
            for _ in 0..300 {
                match rng.next() % 5 {
                    0 => {
                        let logp = 1 + rng.next() % 15;
                        let bit = rng.next().is_multiple_of(1 << logp.min(4));
                        e.bit_logp(bit, logp);
                        ops.push((0, logp, u32::from(bit)));
                    }
                    1 => {
                        let s = (rng.next() % 5) as usize;
                        e.icdf(s, &ICDF, 8);
                        ops.push((1, 8, s as u32));
                    }
                    2 => {
                        let ft = 2 + rng.next() % 100_000;
                        let v = rng.next() % ft;
                        e.uint(v, ft);
                        ops.push((2, ft, v));
                    }
                    3 => {
                        let n = 1 + rng.next() % 16;
                        let v = rng.next() & ((1 << n) - 1);
                        e.bits(v, n);
                        ops.push((3, n, v));
                    }
                    _ => {
                        let ft = 2 + rng.next() % 300;
                        let v = rng.next() % ft;
                        e.encode(v, v + 1, ft);
                        ops.push((4, ft, v));
                    }
                }
            }
            let bytes = e.finish(4000);
            let mut d = RangeDecoder::new(&bytes);
            let mut last = 0;
            for (i, &(kind, p, v)) in ops.iter().enumerate() {
                let got = match kind {
                    0 => u32::from(d.bit_logp(p)),
                    1 => d.icdf(&ICDF, p) as u32,
                    2 => d.uint(p),
                    3 => d.bits(p),
                    _ => {
                        let s = d.decode(p);
                        d.update(s, s + 1, p);
                        s
                    }
                };
                assert_eq!(got, v, "seed {seed}, symbol {i}");
                let t = d.tell_frac();
                assert!(t >= last);
                assert!(d.tell() as u32 * 8 >= t);
                last = t;
            }
        }
    }

    #[test]
    fn garbage_never_panics_and_stays_in_range() {
        let mut rng = Lcg(7);
        for len in 0..64 {
            let bytes: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let mut d = RangeDecoder::new(&bytes);
            for _ in 0..200 {
                assert!(d.uint(300) < 300);
                assert!(d.icdf(&ICDF, 8) < 5);
                let _ = d.bits(13);
                let _ = d.bit_logp(2);
            }
        }
    }
}
