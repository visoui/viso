//! The light an HDR video's code values stand for, and its tone mapping to
//! a display: PQ (SMPTE ST 2084) and HLG (ARIB STD-B67) to linear light,
//! BT.2020's gamut to BT.709's, and highlights above what the display
//! reaches rolled off (the BT.2390 knee, on each pixel's brightest channel
//! so its hue holds).
//!
//! Light is relative to SDR white: `1` is the reference white HDR content
//! is graded against ([`SDR_WHITE_NITS`]), and a display's headroom is how
//! far above it it reaches (`1` for an SDR display).

/// The luminance SDR white stands for in HDR content, in nits.
pub const SDR_WHITE_NITS: f32 = 203.0;

/// The peak an HLG display renders at, and what PQ content without a
/// recorded peak is taken to reach, in nits.
pub const HDR_PEAK_NITS: f32 = 1000.0;

/// How a picture's code values become light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Transfer {
    /// An SDR curve (BT.709, BT.601, sRGB): shown as its values say.
    #[default]
    Sdr,
    /// Perceptual quantizer: absolute display light up to 10 000 nits.
    Pq,
    /// Hybrid log-gamma: scene light, shown at the display's peak.
    Hlg,
}

impl Transfer {
    /// Whether its pictures reach above SDR white.
    pub const fn is_hdr(self) -> bool {
        !matches!(self, Transfer::Sdr)
    }
}

const PQ_M1: f32 = 2610.0 / 16384.0;
const PQ_M2: f32 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f32 = 3424.0 / 4096.0;
const PQ_C2: f32 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f32 = 2392.0 / 4096.0 * 32.0;

/// A PQ code value's display light, in nits.
pub fn pq_to_nits(e: f32) -> f32 {
    let p = e.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1) * 10_000.0
}

/// The PQ code value of `nits`.
pub fn nits_to_pq(nits: f32) -> f32 {
    let y = (nits / 10_000.0).clamp(0.0, 1.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * y) / (1.0 + PQ_C3 * y)).powf(PQ_M2)
}

const HLG_A: f32 = 0.178_832_77;
const HLG_B: f32 = 0.284_668_92;
const HLG_C: f32 = 0.559_910_7;

/// An HLG code value's scene light, `0` to `1`.
pub fn hlg_to_scene(e: f32) -> f32 {
    let e = e.clamp(0.0, 1.0);
    if e <= 0.5 {
        e * e / 3.0
    } else {
        (((e - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
    }
}

/// HLG's system gamma for a display of `peak` nits: 1.2 at 1000 nits.
pub fn hlg_gamma(peak: f32) -> f32 {
    1.2 + 0.42 * (peak.max(1.0) / 1000.0).log10()
}

/// Linear BT.2020 to linear BT.709 (rows).
pub const BT2020_TO_BT709: [[f32; 3]; 3] = [
    [1.660_491, -0.587_641_1, -0.072_849_9],
    [-0.124_550_5, 1.132_899_9, -0.008_349_4],
    [-0.018_150_8, -0.100_578_9, 1.118_729_7],
];

/// BT.2020's luma weights, which HLG's display transform weighs scene light by.
const BT2020_LUMA: [f32; 3] = [0.2627, 0.6780, 0.0593];

/// The light of `rgb`, code values in `transfer` (BT.2020's primaries where
/// `bt2020`, else BT.709's), as linear BT.709 relative to SDR white, out of
/// gamut clipped at black. HLG is shown as a display of `peak` nits would
/// show it.
pub fn decode(rgb: [f32; 3], transfer: Transfer, bt2020: bool, peak: f32) -> [f32; 3] {
    let linear = match transfer {
        Transfer::Sdr => rgb.map(|v| {
            let v = v.clamp(0.0, 1.0);
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }),
        Transfer::Pq => rgb.map(|v| pq_to_nits(v) / SDR_WHITE_NITS),
        Transfer::Hlg => {
            let scene = rgb.map(hlg_to_scene);
            let ys: f32 = (0..3).map(|i| BT2020_LUMA[i] * scene[i]).sum();
            let k = peak / SDR_WHITE_NITS * ys.max(0.0).powf(hlg_gamma(peak) - 1.0);
            scene.map(|v| v * k)
        }
    };
    if !bt2020 {
        return linear;
    }
    BT2020_TO_BT709.map(|row| (0..3).map(|i| row[i] * linear[i]).sum::<f32>().max(0.0))
}

/// Light `v` (relative to SDR white) of content reaching `peak` brought
/// within `headroom`: unchanged below the knee, rolled off above it so
/// `peak` lands on `headroom`, in PQ's perceptual space.
pub fn tone_curve(v: f32, peak: f32, headroom: f32) -> f32 {
    if peak <= headroom || v <= 0.0 {
        return v.max(0.0);
    }
    let pq = |l: f32| nits_to_pq(l * SDR_WHITE_NITS);
    let top = pq(peak);
    let e = pq(v.min(peak)) / top;
    let most = pq(headroom) / top;
    let knee = 1.5 * most - 0.5;
    let e = if e < knee {
        e
    } else {
        let t = (e - knee) / (1.0 - knee);
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * knee
            + (t3 - 2.0 * t2 + t) * (1.0 - knee)
            + (-2.0 * t3 + 3.0 * t2) * most
    };
    pq_to_nits(e * top) / SDR_WHITE_NITS
}

/// `rgb` (relative to SDR white) of content reaching `peak` brought within
/// `headroom` by its brightest channel, so its hue holds.
pub fn tone_map(rgb: [f32; 3], peak: f32, headroom: f32) -> [f32; 3] {
    let m = rgb[0].max(rgb[1]).max(rgb[2]);
    if m <= 0.0 {
        return [0.0; 3];
    }
    let k = tone_curve(m, peak, headroom) / m;
    rgb.map(|v| v * k)
}

/// The peak, relative to SDR white, content in `transfer` is taken to
/// reach: `nits` where it records one, else [`HDR_PEAK_NITS`]; SDR white
/// for SDR.
pub fn content_peak(transfer: Transfer, nits: Option<f32>) -> f32 {
    match transfer {
        Transfer::Sdr => 1.0,
        Transfer::Pq => {
            nits.unwrap_or(HDR_PEAK_NITS)
                .clamp(SDR_WHITE_NITS, 10_000.0)
                / SDR_WHITE_NITS
        }
        Transfer::Hlg => HDR_PEAK_NITS / SDR_WHITE_NITS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pq_and_hlg_read_their_reference_points() {
        // PQ's code for 100 nits is about 0.508, for 203 about 0.58.
        assert!((nits_to_pq(100.0) - 0.508).abs() < 1e-3);
        assert!((pq_to_nits(nits_to_pq(203.0)) - 203.0).abs() < 0.05);
        assert!((pq_to_nits(1.0) - 10_000.0).abs() < 1.0);
        // HLG's 0.5 is a twelfth of its scene light, and its top all of it.
        assert!((hlg_to_scene(0.5) - 1.0 / 12.0).abs() < 1e-6);
        assert!((hlg_to_scene(1.0) - 1.0).abs() < 1e-4);
        assert!((hlg_gamma(1000.0) - 1.2).abs() < 1e-6);
        // HLG's peak white is shown at the display's peak.
        let white = decode([1.0; 3], Transfer::Hlg, true, HDR_PEAK_NITS);
        assert!(
            white
                .iter()
                .all(|&v| (v - HDR_PEAK_NITS / SDR_WHITE_NITS).abs() < 1e-2),
            "{white:?}"
        );
    }

    #[test]
    fn the_curve_keeps_the_shadows_and_lands_the_peak_on_the_headroom() {
        let peak = content_peak(Transfer::Pq, None);
        assert!(
            (tone_curve(0.1, peak, 1.0) - 0.1).abs() < 1e-3,
            "shadows kept"
        );
        assert!(
            (tone_curve(peak, peak, 1.0) - 1.0).abs() < 1e-3,
            "peak on SDR white"
        );
        assert!(
            (tone_curve(peak, peak, 2.0) - 2.0).abs() < 1e-2,
            "peak on a 2× display"
        );
        assert_eq!(
            tone_curve(3.0, peak, 8.0),
            3.0,
            "a display past the peak shows it all"
        );
        let mut last = 0.0;
        for i in 0..=100 {
            let v = tone_curve(peak * i as f32 / 100.0, peak, 1.0);
            assert!(v >= last - 1e-6, "rises");
            last = v;
        }
        // Hue holds: the channels keep their ratios.
        let [r, g, b] = tone_map([4.0, 2.0, 1.0], peak, 1.0);
        assert!((r / g - 2.0).abs() < 1e-4 && (g / b - 2.0).abs() < 1e-4);
        // BT.2020's white is BT.709's.
        let w = decode([nits_to_pq(203.0); 3], Transfer::Pq, true, HDR_PEAK_NITS);
        assert!(w.iter().all(|&v| (v - 1.0).abs() < 1e-3), "{w:?}");
    }
}
