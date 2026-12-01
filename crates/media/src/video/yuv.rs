//! 4:2:0 Y′CbCr pictures to RGBA rows, for a player whose pictures come as
//! planes.

use std::sync::OnceLock;

use viso_handle::hdr::{self, Transfer};
use viso_handle::{Nv12, YuvMatrix};

/// One plane: its bytes from the picture's top-left sample, the bytes
/// between rows, and between samples of a row (1 planar, 2 interleaved).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Plane<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) row_stride: usize,
    pub(crate) pixel_stride: usize,
}

/// The matrix a picture `height` rows tall is taken to use when it does not
/// say: BT.709 for high definition, BT.601 below.
#[cfg_attr(
    not(any(
        target_os = "android",
        target_os = "linux",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )),
    allow(dead_code)
)]
pub(crate) fn matrix_for_height(height: u32) -> YuvMatrix {
    if height >= 720 {
        YuvMatrix::Bt709
    } else {
        YuvMatrix::Bt601
    }
}

/// Writes the `width` × `height` picture in `y`, `u` and `v` (chroma at half
/// resolution both ways), encoded through `matrix` in full or studio range,
/// into `out` as opaque RGBA rows `width * 4` bytes long. Returns `false`, writing nothing, when a plane is too short for the
/// picture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn to_rgba(
    width: usize,
    height: usize,
    y: Plane<'_>,
    u: Plane<'_>,
    v: Plane<'_>,
    matrix: YuvMatrix,
    full_range: bool,
    out: &mut Vec<u8>,
) -> bool {
    let (cw, ch) = (width.div_ceil(2), height.div_ceil(2));
    let fits = |p: &Plane<'_>, w: usize, h: usize| {
        h == 0 || w == 0 || p.bytes.len() > (h - 1) * p.row_stride + (w - 1) * p.pixel_stride
    };
    if !fits(&y, width, height) || !fits(&u, cw, ch) || !fits(&v, cw, ch) {
        return false;
    }
    // The rows over 8-bit codes, in 1/65536.
    let fixed = |v: f32| (v * 65536.0).round() as i32;
    let [r, g, b] = matrix.rows(full_range);
    let (ky, k0) = (fixed(r[0]), fixed(r[3] * 255.0));
    let (kvr, kug, kvg, kub) = (fixed(r[2]), fixed(g[1]), fixed(g[2]), fixed(b[1]));
    let (g0, b0) = (fixed(g[3] * 255.0), fixed(b[3] * 255.0));
    out.clear();
    out.resize(width * height * 4, 0);
    for (row, line) in out.chunks_exact_mut(width * 4).enumerate() {
        let ys = &y.bytes[row * y.row_stride..];
        let us = &u.bytes[(row / 2) * u.row_stride..];
        let vs = &v.bytes[(row / 2) * v.row_stride..];
        for (col, texel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let l = i32::from(ys[col * y.pixel_stride]) * ky;
            let cb = i32::from(us[(col / 2) * u.pixel_stride]);
            let cr = i32::from(vs[(col / 2) * v.pixel_stride]);
            let channel = |x: i32| ((x + 32768) >> 16).clamp(0, 255) as u8;
            texel[0] = channel(l + kvr * cr + k0);
            texel[1] = channel(l + kug * cb + kvg * cr + g0);
            texel[2] = channel(l + kub * cb + b0);
            texel[3] = 255;
        }
    }
    true
}

/// Writes `picture` into `out` as opaque RGBA rows `width * 4` bytes long:
/// 8-bit SDR planes as [`to_rgba`] does, wide (P010) and HDR ones through
/// their light, HDR tone-mapped down to SDR white and BT.2020 brought into
/// sRGB's gamut. Returns `false`, writing nothing, when a plane is too
/// short for the picture.
pub(crate) fn nv12_to_rgba(picture: &Nv12<'_>, out: &mut Vec<u8>) -> bool {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let plane = |bytes, row_stride, pixel_stride| Plane {
        bytes,
        row_stride,
        pixel_stride,
    };
    if !picture.wide && !picture.transfer.is_hdr() {
        return to_rgba(
            w,
            h,
            plane(picture.y, picture.y_stride, 1),
            plane(picture.uv, picture.uv_stride, 2),
            plane(
                picture.uv.get(1..).unwrap_or_default(),
                picture.uv_stride,
                2,
            ),
            picture.matrix,
            picture.full_range,
            out,
        );
    }
    let bytes = if picture.wide { 2 } else { 1 };
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let fits = |p: &[u8], stride: usize, row: usize, rows: usize| {
        rows == 0 || row == 0 || p.len() >= (rows - 1) * stride + row
    };
    if !fits(picture.y, picture.y_stride, w * bytes, h)
        || !fits(picture.uv, picture.uv_stride, cw * 2 * bytes, ch)
    {
        return false;
    }
    let sample = |p: &[u8], at: usize| -> f32 {
        if picture.wide {
            f32::from(u16::from_le_bytes([p[at], p[at + 1]])) / 65535.0
        } else {
            f32::from(p[at]) / 255.0
        }
    };
    let rows = picture.rows();
    let light = Light::of(picture.transfer, picture.matrix == YuvMatrix::Bt2020);
    out.clear();
    out.resize(w * h * 4, 0);
    for (row, line) in out.chunks_exact_mut(w * 4).enumerate() {
        let ys = &picture.y[row * picture.y_stride..];
        let uvs = &picture.uv[(row / 2) * picture.uv_stride..];
        for (col, texel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let y = sample(ys, col * bytes);
            let cb = sample(uvs, (col / 2) * 2 * bytes);
            let cr = sample(uvs, (col / 2) * 2 * bytes + bytes);
            let ycc = [y, cb, cr, 1.0];
            let rgb = rows.map(|r| (0..4).map(|i| r[i] * ycc[i]).sum::<f32>().clamp(0.0, 1.0));
            let [r, g, b] = light.encode(rgb);
            *texel = [r, g, b, 255];
        }
    }
    true
}

/// Entries of the tables the light is read through.
const TABLE: usize = 4096;

/// How gamma-encoded R'G'B' of one transfer becomes sRGB-encoded bytes:
/// tabulated, as [`hdr`] computes it.
struct Light {
    transfer: Transfer,
    bt2020: bool,
}

/// A curve over `[0, 1]`, read with linear interpolation.
struct Table(Box<[f32; TABLE + 1]>);

impl Table {
    fn new(f: impl Fn(f32) -> f32) -> Table {
        let mut t = Box::new([0.0; TABLE + 1]);
        for (i, v) in t.iter_mut().enumerate() {
            *v = f(i as f32 / TABLE as f32);
        }
        Table(t)
    }

    #[inline(always)]
    fn at(&self, v: f32) -> f32 {
        let x = v.clamp(0.0, 1.0) * TABLE as f32;
        let i = (x as usize).min(TABLE - 1);
        self.0[i] + (self.0[i + 1] - self.0[i]) * (x - i as f32)
    }
}

/// The tables, made once: each transfer's light, the tone curve (as the
/// ratio it scales by, over the square root of a share of the peak), and
/// sRGB's encoding.
struct Tables {
    pq: Table,
    hlg: Table,
    srgb: Table,
    pq_tone: Table,
    hlg_tone: Table,
}

/// Linear light `l` in `[0, 1]` as its 8-bit sRGB code.
pub(crate) fn encode_srgb(l: f32) -> u8 {
    (tables().srgb.at(l) * 255.0 + 0.5) as u8
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let tone = |transfer| {
            let peak = hdr::content_peak(transfer, None);
            Table::new(move |s: f32| {
                let v = (s * s * peak).max(1e-6);
                hdr::tone_curve(v, peak, 1.0) / v
            })
        };
        Tables {
            pq: Table::new(|e| hdr::pq_to_nits(e) / hdr::SDR_WHITE_NITS),
            hlg: Table::new(hdr::hlg_to_scene),
            srgb: Table::new(|l| {
                if l <= 0.003_130_8 {
                    l * 12.92
                } else {
                    1.055 * l.powf(1.0 / 2.4) - 0.055
                }
            }),
            pq_tone: tone(Transfer::Pq),
            hlg_tone: tone(Transfer::Hlg),
        }
    })
}

impl Light {
    fn of(transfer: Transfer, bt2020: bool) -> Light {
        Light { transfer, bt2020 }
    }

    #[inline]
    fn encode(&self, rgb: [f32; 3]) -> [u8; 3] {
        let byte = |v: f32| (v * 255.0 + 0.5) as u8;
        let t = tables();
        let (linear, tone) = match self.transfer {
            // An SDR curve: its values shown as they are.
            Transfer::Sdr => return rgb.map(byte),
            Transfer::Pq => (rgb.map(|v| t.pq.at(v)), &t.pq_tone),
            Transfer::Hlg => {
                let scene = rgb.map(|v| t.hlg.at(v));
                let peak = hdr::HDR_PEAK_NITS;
                let ys = 0.2627 * scene[0] + 0.6780 * scene[1] + 0.0593 * scene[2];
                // The display transform's gamma at a 1000-nit peak is 1.2.
                let k = peak / hdr::SDR_WHITE_NITS * ys.max(1e-6).powf(0.2);
                (scene.map(|v| v * k), &t.hlg_tone)
            }
        };
        let linear = if self.bt2020 {
            hdr::BT2020_TO_BT709
                .map(|row| (row[0] * linear[0] + row[1] * linear[1] + row[2] * linear[2]).max(0.0))
        } else {
            linear
        };
        let peak = hdr::content_peak(self.transfer, None);
        let m = linear[0].max(linear[1]).max(linear[2]);
        let k = if m > 0.0 {
            tone.at((m / peak).sqrt())
        } else {
            0.0
        };
        linear.map(|v| byte(t.srgb.at(v * k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_range_planes_become_full_range_rgba_planar_or_interleaved() {
        // Studio white and black, sharing neutral chroma.
        let y = [235, 16, 81, 41];
        let (u, v) = ([128u8], [128u8]);
        let plane = |bytes, row_stride, pixel_stride| Plane {
            bytes,
            row_stride,
            pixel_stride,
        };
        let mut out = Vec::new();
        assert!(to_rgba(
            2,
            1,
            plane(&y[..2], 2, 1),
            plane(&u, 1, 1),
            plane(&v, 1, 1),
            YuvMatrix::Bt601,
            false,
            &mut out
        ));
        assert_eq!(out, [255, 255, 255, 255, 0, 0, 0, 255]);

        // Red (Y 81, Cb 90, Cr 240) through interleaved chroma, Cb then Cr.
        let uv = [90u8, 240];
        assert!(to_rgba(
            1,
            1,
            plane(&[81], 1, 1),
            plane(&uv[..], 2, 2),
            plane(&uv[1..], 2, 2),
            YuvMatrix::Bt601,
            false,
            &mut out
        ));
        let [r, g, b, a] = out[..] else { panic!() };
        assert!(r >= 250 && g <= 5 && b <= 5 && a == 255, "{out:?}");

        // A plane too short for the picture writes nothing.
        assert!(!to_rgba(
            2,
            2,
            plane(&y[..3], 2, 1),
            plane(&u, 1, 1),
            plane(&v, 1, 1),
            YuvMatrix::Bt709,
            false,
            &mut out
        ));
        assert_eq!(matrix_for_height(1080), YuvMatrix::Bt709);
        assert_eq!(matrix_for_height(480), YuvMatrix::Bt601);

        // Full range: code 0 is black, 255 white.
        let y = [255u8, 0];
        assert!(to_rgba(
            2,
            1,
            plane(&y, 2, 1),
            plane(&u, 1, 1),
            plane(&v, 1, 1),
            YuvMatrix::Bt2020,
            true,
            &mut out
        ));
        assert_eq!(out, [255, 255, 255, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn p010_and_hdr_planes_become_sdr_rgba_through_their_light() {
        let picture = |y: &'static [u8], uv: &'static [u8], transfer| Nv12 {
            width: 2,
            height: 2,
            y,
            y_stride: 4,
            uv,
            uv_stride: 4,
            matrix: YuvMatrix::Bt2020,
            full_range: true,
            left_chroma: true,
            wide: true,
            transfer,
        };
        // Full-range luma at 0.58 of PQ (about SDR white), neutral chroma.
        let code = ((0.58f32 * 65535.0) as u16).to_le_bytes();
        let mid = 0x8000u16.to_le_bytes();
        let y: &'static [u8] = Box::leak(code.repeat(4).into_boxed_slice());
        let uv: &'static [u8] = Box::leak(mid.repeat(2).into_boxed_slice());
        let mut out = Vec::new();
        assert!(nv12_to_rgba(&picture(y, uv, Transfer::Pq), &mut out));
        // SDR white comes out a little under white: the knee eases what is
        // near the top of an SDR display.
        assert!(
            out[0] > 200 && out[0] == out[1] && out[1] == out[2] && out[3] == 255,
            "{out:?}"
        );
        // PQ's top, 10 000 nits, lands on white, not past it.
        let top: &'static [u8] = Box::leak(Box::new([0xffu8; 8]));
        assert!(nv12_to_rgba(&picture(top, uv, Transfer::Pq), &mut out));
        assert_eq!(&out[..4], &[255, 255, 255, 255]);
        // A ten-bit SDR picture reads as its eight-bit codes would.
        assert!(nv12_to_rgba(&picture(y, uv, Transfer::Sdr), &mut out));
        assert_eq!(out[0], (0.58f32 * 255.0 + 0.5) as u8);
        // HLG at 0.75 (about SDR white on a 1000-nit display) is near white.
        let hlg = ((0.75f32 * 65535.0) as u16).to_le_bytes();
        let y: &'static [u8] = Box::leak(hlg.repeat(4).into_boxed_slice());
        assert!(nv12_to_rgba(&picture(y, uv, Transfer::Hlg), &mut out));
        assert!(out[0] > 190, "{out:?}");
        // A plane too short is refused.
        assert!(!nv12_to_rgba(
            &picture(&y[..6], uv, Transfer::Hlg),
            &mut out
        ));
    }
}
