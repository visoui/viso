//! The forward DCT of an 8×8 block and its quantization, folded into one
//! multiply per coefficient.
//!
//! The transform is the Arai–Agui–Nakajima factorization in `f32`: five
//! multiplies per eight samples, its outputs off from the true DCT by a
//! known factor per frequency that the quantizer's reciprocals absorb. Each
//! 1-D pass runs over all eight rows (or columns) of the block at once, eight
//! lanes wide, so it compiles to vector arithmetic.

/// The natural (row-major) index of each coefficient in zigzag order, the
/// order a scan and a quantization table store them in.
pub(super) const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The luminance quantization table the JPEG standard gives as typical, row
/// by row: the table at quality 50.
const LUMA: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, //
    12, 12, 14, 19, 26, 58, 60, 55, //
    14, 13, 16, 24, 40, 57, 69, 56, //
    14, 17, 22, 29, 51, 87, 80, 62, //
    18, 22, 37, 56, 68, 109, 103, 77, //
    24, 35, 55, 64, 81, 104, 113, 92, //
    49, 64, 78, 87, 103, 121, 120, 101, //
    72, 92, 95, 98, 112, 100, 103, 99,
];

/// The chrominance table the standard gives as typical, row by row.
const CHROMA: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, //
    18, 21, 26, 66, 99, 99, 99, 99, //
    24, 26, 56, 99, 99, 99, 99, 99, //
    47, 66, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99, //
    99, 99, 99, 99, 99, 99, 99, 99,
];

/// The factor by which the transform's output at each frequency exceeds the
/// true DCT's, per axis: `√2·cos(kπ/16)`, and `1` at zero.
const AAN: [f32; 8] = [
    1.0,
    1.387_039_8,
    1.306_563,
    1.175_875_6,
    1.0,
    0.785_694_96,
    0.541_196_1,
    0.275_899_38,
];

/// The largest coefficient magnitude a baseline scan codes: eleven bits of
/// DC difference, ten of AC.
const LIMIT: f32 = 1023.0;

/// One block's samples, level-shifted to center on zero, row by row.
pub(super) type Block = [[f32; 8]; 8];

/// A quantization table and the reciprocals that quantize the transform's
/// output with it.
pub(super) struct Quantizer {
    /// The step per coefficient, in natural order: what the file records.
    pub(super) table: [u8; 64],
    /// The multiplier per coefficient, in the transposed order the transform
    /// leaves its output in: the reciprocal of the step times the
    /// transform's scale.
    scale: [f32; 64],
}

impl Quantizer {
    /// The luminance quantizer at `quality` (`1..=100`).
    pub(super) fn luma(quality: u8) -> Quantizer {
        Quantizer::new(&LUMA, quality)
    }

    /// The chrominance quantizer at `quality` (`1..=100`).
    pub(super) fn chroma(quality: u8) -> Quantizer {
        Quantizer::new(&CHROMA, quality)
    }

    /// `base` scaled to `quality` the way the IJG library scales it: a
    /// percentage `5000 / q` below 50 and `200 - 2q` from there, each step
    /// rounded and held within `1..=255`. Quality 100 quantizes by 1 alone.
    fn new(base: &[u8; 64], quality: u8) -> Quantizer {
        let q = u32::from(quality.clamp(1, 100));
        let percent = if q < 50 { 5000 / q } else { 200 - 2 * q };
        let table = base.map(|b| ((u32::from(b) * percent + 50) / 100).clamp(1, 255) as u8);
        let mut scale = [0.0; 64];
        for (i, s) in scale.iter_mut().enumerate() {
            let (h, v) = (i / 8, i % 8);
            let step = f32::from(table[v * 8 + h]);
            *s = 1.0 / (step * AAN[h] * AAN[v] * 8.0);
        }
        Quantizer { table, scale }
    }

    /// `block` transformed and quantized, in zigzag order, with a mask of
    /// which coefficients are nonzero (bit `k` for the `k`-th).
    #[inline]
    pub(super) fn quantize(&self, block: &mut Block, out: &mut [i16; 64]) -> u64 {
        // Columns first: each row of `block` is a lane vector.
        transform(block);
        let mut t = [[0.0f32; 8]; 8];
        for (y, row) in block.iter().enumerate() {
            for (x, &v) in row.iter().enumerate() {
                t[x][y] = v;
            }
        }
        // Then rows, now laid out as columns: `t[h][v]` holds horizontal
        // frequency `h` of vertical frequency `v`.
        transform(&mut t);
        let flat = t.as_flattened();
        let mut q = [0i16; 64];
        for ((q, &c), &s) in q.iter_mut().zip(flat).zip(&self.scale) {
            *q = (c * s).round().clamp(-LIMIT, LIMIT) as i16;
        }
        let mut mask = 0u64;
        for (k, (o, &n)) in out.iter_mut().zip(&ZIGZAG).enumerate() {
            // The natural index `v·8 + h` sits at `h·8 + v`.
            let n = usize::from(n);
            let v = q[(n & 7) * 8 + (n >> 3)];
            *o = v;
            mask |= u64::from(v != 0) << k;
        }
        mask
    }
}

/// The 1-D transform of eight vectors, lane by lane: `v[k]` becomes the
/// `k`-th frequency of each lane's eight samples, scaled per [`AAN`].
#[inline(always)]
#[expect(
    clippy::needless_range_loop,
    reason = "each step reads and writes all eight vectors in one lane"
)]
fn transform(v: &mut Block) {
    const C4: f32 = 0.707_106_77; // cos(4π/16)
    const C6: f32 = 0.382_683_43; // cos(6π/16)
    const C2_C6: f32 = 0.541_196_1; // cos(2π/16) − cos(6π/16)
    const C2C6: f32 = 1.306_563; // cos(2π/16) + cos(6π/16)
    for x in 0..8 {
        let s07 = v[0][x] + v[7][x];
        let d07 = v[0][x] - v[7][x];
        let s16 = v[1][x] + v[6][x];
        let d16 = v[1][x] - v[6][x];
        let s25 = v[2][x] + v[5][x];
        let d25 = v[2][x] - v[5][x];
        let s34 = v[3][x] + v[4][x];
        let d34 = v[3][x] - v[4][x];

        // Even frequencies, from the sums.
        let a = s07 + s34;
        let b = s16 + s25;
        let c = s16 - s25;
        let d = s07 - s34;
        v[0][x] = a + b;
        v[4][x] = a - b;
        let e = (c + d) * C4;
        v[2][x] = d + e;
        v[6][x] = d - e;

        // Odd frequencies, from the differences.
        let a = d34 + d25;
        let b = d25 + d16;
        let c = d16 + d07;
        let r = (a - c) * C6;
        let p = a * C2_C6 + r;
        let q = c * C2C6 + r;
        let m = b * C4;
        let s = d07 + m;
        let t = d07 - m;
        v[5][x] = t + p;
        v[3][x] = t - p;
        v[1][x] = s + q;
        v[7][x] = s - q;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The DCT of `block` by its definition, in natural order, divided by the
    /// steps of `table` and rounded.
    fn reference(block: &Block, table: &[u8; 64]) -> [i16; 64] {
        use std::f64::consts::PI;
        let mut out = [0i16; 64];
        for v in 0..8 {
            for h in 0..8 {
                let mut sum = 0.0f64;
                for (y, row) in block.iter().enumerate() {
                    for (x, &s) in row.iter().enumerate() {
                        sum += f64::from(s)
                            * ((2 * x + 1) as f64 * h as f64 * PI / 16.0).cos()
                            * ((2 * y + 1) as f64 * v as f64 * PI / 16.0).cos();
                    }
                }
                let cu = if h == 0 { 0.5f64.sqrt() } else { 1.0 };
                let cv = if v == 0 { 0.5f64.sqrt() } else { 1.0 };
                let f = 0.25 * cu * cv * sum;
                out[v * 8 + h] = (f / f64::from(table[v * 8 + h])).round() as i16;
            }
        }
        out
    }

    #[test]
    fn transform_matches_the_definition() {
        let mut seed = 0x9e37_79b9u32;
        let quantizer = Quantizer::new(&[1; 64], 50);
        for _ in 0..64 {
            let mut block = [[0.0f32; 8]; 8];
            for s in block.as_flattened_mut() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *s = (seed >> 24) as f32 - 128.0;
            }
            let expected = reference(&block, &quantizer.table);
            let mut out = [0; 64];
            let mask = quantizer.quantize(&mut block.clone(), &mut out);
            for (k, &n) in ZIGZAG.iter().enumerate() {
                let e = expected[usize::from(n)];
                assert!(
                    (out[k] - e).abs() <= 1,
                    "coefficient {n}: {} vs {e}",
                    out[k]
                );
                assert_eq!(mask >> k & 1 == 1, out[k] != 0);
            }
        }
    }

    #[test]
    fn quality_scales_the_tables() {
        assert_eq!(Quantizer::luma(50).table, LUMA);
        assert_eq!(Quantizer::luma(100).table, [1; 64]);
        assert_eq!(Quantizer::chroma(1).table, [255; 64]);
        // Quality 0 is held at 1.
        assert_eq!(Quantizer::luma(0).table, Quantizer::luma(1).table);
    }
}
