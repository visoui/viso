//! The fixed-point primitives SILK is specified in. Every one wraps on
//! overflow the way two's-complement hardware does, so a malformed stream
//! decodes to noise rather than a panic.

/// `(a * (b as i16)) >> 16`, rounded down.
#[inline(always)]
pub fn smulwb(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b as i16)) >> 16) as i32
}

/// `a + smulwb(b, c)`.
#[inline(always)]
pub fn smlawb(a: i32, b: i32, c: i32) -> i32 {
    a.wrapping_add(smulwb(b, c))
}

/// The product of the low halves.
#[inline(always)]
pub fn smulbb(a: i32, b: i32) -> i32 {
    i32::from(a as i16) * i32::from(b as i16)
}

/// `a + smulbb(b, c)`.
#[inline(always)]
pub fn smlabb(a: i32, b: i32, c: i32) -> i32 {
    a.wrapping_add(smulbb(b, c))
}

/// `(a * b) >> 16` with a 32-bit `b`.
#[inline(always)]
pub fn smulww(a: i32, b: i32) -> i32 {
    smulwb(a, b).wrapping_add(a.wrapping_mul(rshift_round(b, 16)))
}

/// `a + smulww(b, c)`.
#[inline(always)]
pub fn smlaww(a: i32, b: i32, c: i32) -> i32 {
    smlawb(a, b, c).wrapping_add(b.wrapping_mul(rshift_round(c, 16)))
}

/// The high 32 bits of the 64-bit product.
#[inline(always)]
pub fn smmul(a: i32, b: i32) -> i32 {
    ((i64::from(a) * i64::from(b)) >> 32) as i32
}

/// `a >> shift`, rounded to nearest; `shift` at least 1.
#[inline(always)]
pub fn rshift_round(a: i32, shift: u32) -> i32 {
    if shift == 1 {
        (a >> 1) + (a & 1)
    } else {
        ((a >> (shift - 1)) + 1) >> 1
    }
}

/// [`rshift_round`] on 64 bits.
#[inline(always)]
pub fn rshift_round64(a: i64, shift: u32) -> i64 {
    if shift == 1 {
        (a >> 1) + (a & 1)
    } else {
        ((a >> (shift - 1)) + 1) >> 1
    }
}

/// `a << shift`, wrapping.
#[inline(always)]
pub fn lshift(a: i32, shift: u32) -> i32 {
    ((a as u32) << shift) as i32
}

/// Clamped to an `i16`.
#[inline(always)]
pub fn sat16(a: i32) -> i32 {
    a.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

/// `a - b`, saturating.
#[inline(always)]
pub fn sub_sat32(a: i32, b: i32) -> i32 {
    a.saturating_sub(b)
}

/// `a << shift`, saturating to an `i32`.
#[inline(always)]
pub fn lshift_sat32(a: i32, shift: u32) -> i32 {
    let lo = i32::MIN >> shift;
    let hi = i32::MAX >> shift;
    lshift(a.clamp(lo, hi), shift)
}

/// `a` limited to the range between `l1` and `l2`, either bound first.
#[inline(always)]
pub fn limit(a: i32, l1: i32, l2: i32) -> i32 {
    if l1 > l2 {
        if a > l1 {
            l1
        } else if a < l2 {
            l2
        } else {
            a
        }
    } else if a > l2 {
        l2
    } else if a < l1 {
        l1
    } else {
        a
    }
}

/// Leading zeros of a 32-bit value; 32 for 0.
#[inline(always)]
pub fn clz32(a: i32) -> i32 {
    (a as u32).leading_zeros() as i32
}

/// The next value of the linear congruential generator.
#[inline(always)]
pub fn rand(seed: i32) -> i32 {
    907_633_515i32.wrapping_add(seed.wrapping_mul(196_314_165))
}

/// `a / b`, 0 for a zero divisor and wrapping for the one overflow.
#[inline(always)]
pub fn div32(a: i32, b: i32) -> i32 {
    if b == 0 { 0 } else { a.wrapping_div(b) }
}

/// The leading zeros and the 7 bits after the leading one.
#[inline(always)]
fn clz_frac(a: i32) -> (i32, i32) {
    let lz = clz32(a);
    let frac = (a as u32).rotate_right((24 - lz) as u32 & 31) as i32 & 0x7f;
    (lz, frac)
}

/// An approximate square root.
pub fn sqrt_approx(x: i32) -> i32 {
    if x <= 0 {
        return 0;
    }
    let (lz, frac_q7) = clz_frac(x);
    let mut y = if lz & 1 != 0 { 32768 } else { 46214 };
    y >>= lz >> 1;
    smlawb(y, y, smulbb(213, frac_q7))
}

/// An approximation of `(a << q_res) / b`.
pub fn div32_varq(a: i32, b: i32, q_res: i32) -> i32 {
    if b == 0 {
        return 0;
    }
    let a_headrm = clz32(a.wrapping_abs()) - 1;
    let a_nrm = lshift(a, a_headrm.max(0) as u32);
    let b_headrm = clz32(b.wrapping_abs()) - 1;
    let b_nrm = lshift(b, b_headrm.max(0) as u32);
    let b_inv = div32(i32::MAX >> 2, b_nrm >> 16);
    let mut result = smulwb(a_nrm, b_inv);
    let a_nrm = a_nrm.wrapping_sub(lshift(smmul(b_nrm, result), 3));
    result = smlawb(result, a_nrm, b_inv);
    let lshift_n = 29 + a_headrm - b_headrm - q_res;
    if lshift_n < 0 {
        lshift_sat32(result, (-lshift_n).min(31) as u32)
    } else if lshift_n < 32 {
        result >> lshift_n
    } else {
        0
    }
}

/// An approximation of `(1 << q_res) / b`.
pub fn inverse32_varq(b: i32, q_res: i32) -> i32 {
    if b == 0 {
        return 0;
    }
    let b_headrm = clz32(b.wrapping_abs()) - 1;
    let b_nrm = lshift(b, b_headrm.max(0) as u32);
    let b_inv = div32(i32::MAX >> 2, b_nrm >> 16);
    let mut result = lshift(b_inv, 16);
    let err_q32 = lshift((1 << 29) - smulwb(b_nrm, b_inv), 3);
    result = smlaww(result, err_q32, b_inv);
    let lshift_n = 61 - b_headrm - q_res;
    if lshift_n <= 0 {
        lshift_sat32(result, (-lshift_n).min(31) as u32)
    } else if lshift_n < 32 {
        result >> lshift_n
    } else {
        0
    }
}

/// `2^(x / 128)` approximately; 0 below 0.
pub fn log2lin(in_log_q7: i32) -> i32 {
    if in_log_q7 < 0 {
        return 0;
    }
    let mut out = 1i32.wrapping_shl((in_log_q7 >> 7) as u32);
    let frac_q7 = in_log_q7 & 0x7f;
    let poly = smlawb(frac_q7, smulbb(frac_q7, 128 - frac_q7), -174);
    if in_log_q7 < 2048 {
        out = out.wrapping_add(out.wrapping_mul(poly) >> 7);
    } else {
        out = out.wrapping_add((out >> 7).wrapping_mul(poly));
    }
    out
}

/// The energy of `x` and the right shift that keeps it in 31 bits.
pub fn sum_sqr_shift(x: &[i16]) -> (i32, i32) {
    let len = x.len() as isize - 1;
    let mut nrg: i32 = 0;
    let mut shft: i32 = 0;
    let mut i: isize = 0;
    let sq = |v: i16| i32::from(v) * i32::from(v);
    while i < len {
        nrg = nrg.wrapping_add(sq(x[i as usize]));
        nrg = nrg.wrapping_add(sq(x[i as usize + 1]));
        if nrg < 0 {
            nrg = ((nrg as u32) >> 2) as i32;
            shft = 2;
            break;
        }
        i += 2;
    }
    while i < len {
        let tmp = sq(x[i as usize]).wrapping_add(sq(x[i as usize + 1]));
        nrg = (nrg as u32).wrapping_add((tmp as u32) >> shft) as i32;
        if nrg < 0 {
            nrg = ((nrg as u32) >> 2) as i32;
            shft += 2;
        }
        i += 2;
    }
    if i == len {
        let tmp = sq(x[i as usize]);
        nrg = (nrg as u32).wrapping_add((tmp as u32) >> shft) as i32;
    }
    if nrg as u32 & 0xC000_0000 != 0 {
        nrg = ((nrg as u32) >> 2) as i32;
        shft += 2;
    }
    (nrg, shft)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_multiplies_match_their_definitions() {
        for &(a, b) in &[
            (123_456_789, -5000),
            (-98_765_432, 32767),
            (i32::MAX, i32::MIN),
            (65535, -1),
            (-1, 65535),
        ] {
            let ref_wb = ((a >> 16) * i32::from(b as i16))
                .wrapping_add(((a & 0xffff) * i32::from(b as i16)) >> 16);
            assert_eq!(smulwb(a, b), ref_wb);
        }
        assert_eq!(rshift_round(5, 1), 3);
        assert_eq!(rshift_round(-5, 2), -1);
        assert_eq!(sqrt_approx(1 << 20), 1024);
        assert_eq!(log2lin(7 << 7), 128);
    }

    #[test]
    fn the_energy_of_a_loud_vector_is_shifted_into_range() {
        let x = [i16::MAX; 64];
        let (nrg, shift) = sum_sqr_shift(&x);
        assert!(nrg > 0 && shift > 0);
        assert_eq!(sum_sqr_shift(&[3, 4]), (25, 0));
        assert_eq!(sum_sqr_shift(&[3, 4, 12]), (169, 0));
    }
}
