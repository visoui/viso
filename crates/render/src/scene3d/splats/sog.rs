//! SOG splat archives: a `meta.json` and lossless images of the splats'
//! quantized parts, a texel a splat, row by row from the top left; in a ZIP
//! archive or as files of their own. Versions 2 and 3: means in sixteen
//! bits over a logarithmic range, scales and the zeroth harmonic through
//! codebooks, turns as a smallest-three quaternion (2) or an exponential
//! map (3), opacity a byte (2) or its square over 204 (3); the higher
//! harmonics, where it has them, a palette of coefficients through a
//! codebook and a label a splat.

use viso_ende::JsonValue;
use viso_image::raster::decode_straight;
use viso_math::{LinearStraight, Quat, Vec3};

use super::{SH_C0, SPLAT_DEGREE, Splat, SplatHarmonics, Splats, coefficients_of, srgb_to_linear};

/// Why a SOG archive does not read as splats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SogError {
    /// Not a ZIP archive, or a broken one.
    Archive,
    /// No such file in it: its name.
    Missing(String),
    /// Its `meta.json` lacks or misreads a field: its name.
    Meta(&'static str),
    /// A version it does not read.
    Version(u32),
    /// An image that does not decode, or holds fewer texels than splats:
    /// its name.
    Image(String),
}

impl core::fmt::Display for SogError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SogError::Archive => f.write_str("not a ZIP archive"),
            SogError::Missing(name) => write!(f, "it has no `{name}`"),
            SogError::Meta(field) => write!(f, "its meta.json has no good `{field}`"),
            SogError::Version(v) => write!(f, "version {v} is not read"),
            SogError::Image(name) => write!(f, "`{name}` does not decode as its splats' texels"),
        }
    }
}

impl std::error::Error for SogError {}

/// The splats of `bytes`, a SOG archive: a ZIP of `meta.json` and the
/// images it names, stored or deflated, with their higher harmonics to
/// the third degree where it has them; their colors are taken as sRGB.
pub fn read_sog(bytes: &[u8]) -> Result<Splats, SogError> {
    let entries = zip_entries(bytes)?;
    read_sog_with(|name| {
        let (_, method, data, size) = entries.iter().find(|e| e.0 == name)?;
        match method {
            0 => Some(data.to_vec()),
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, *size).ok(),
            _ => None,
        }
    })
}

/// The splats of a SOG whose files `file` gives by name, `meta.json`
/// first: as [`read_sog`], its files of their own.
pub fn read_sog_with(mut file: impl FnMut(&str) -> Option<Vec<u8>>) -> Result<Splats, SogError> {
    let meta = file("meta.json").ok_or_else(|| SogError::Missing("meta.json".into()))?;
    let meta = core::str::from_utf8(&meta).map_err(|_| SogError::Meta("meta.json"))?;
    let meta = JsonValue::parse(meta).map_err(|_| SogError::Meta("meta.json"))?;
    let version = meta
        .get("version")
        .and_then(JsonValue::as_f64)
        .unwrap_or(2.0) as u32;
    if !(2..=3).contains(&version) {
        return Err(SogError::Version(version));
    }
    let count = meta
        .get("count")
        .and_then(JsonValue::as_f64)
        .ok_or(SogError::Meta("count"))? as usize;
    let floats = |part: &'static str, field: &'static str, len: usize| {
        let v: Vec<f32> = meta
            .get(part)
            .and_then(|p| p.get(field))
            .and_then(JsonValue::as_array)
            .ok_or(SogError::Meta(field))?
            .iter()
            .map(|x| x.as_f64().map(|x| x as f32))
            .collect::<Option<_>>()
            .ok_or(SogError::Meta(field))?;
        if v.len() < len {
            return Err(SogError::Meta(field));
        }
        Ok(v)
    };
    let mut image = |part: &'static str, k: usize| -> Result<Vec<u8>, SogError> {
        let name = meta
            .get(part)
            .and_then(|p| p.get("files"))
            .and_then(JsonValue::as_array)
            .and_then(|f| f.get(k))
            .and_then(JsonValue::as_str)
            .ok_or(SogError::Meta("files"))?;
        let bytes = file(name).ok_or_else(|| SogError::Missing(name.into()))?;
        match decode_straight(&bytes) {
            Ok(img) if img.width as usize * img.height as usize >= count => Ok(img.rgba),
            _ => Err(SogError::Image(name.into())),
        }
    };
    let (mins, maxs) = (floats("means", "mins", 3)?, floats("means", "maxs", 3)?);
    let scales = floats("scales", "codebook", 256)?;
    let colors = floats("sh0", "codebook", 256)?;
    let (lo, hi) = (image("means", 0)?, image("means", 1)?);
    let (sizes, turns, dc) = (image("scales", 0)?, image("quats", 0)?, image("sh0", 0)?);
    let unlog = |n: f32| n.signum() * (n.abs().exp() - 1.0);
    let mut splats = Vec::with_capacity(count);
    for i in 0..count {
        let t = i * 4;
        let mean = core::array::from_fn::<f32, 3, _>(|c| {
            let q = f32::from(u16::from(lo[t + c]) | u16::from(hi[t + c]) << 8) / 65535.0;
            unlog(mins[c] + (maxs[c] - mins[c]) * q)
        });
        let scale = core::array::from_fn::<f32, 3, _>(|c| scales[usize::from(sizes[t + c])].exp());
        let q = &turns[t..t + 4];
        let [w, x, y, z] = if version >= 3 {
            exp_map(q[0], q[1], q[2])
        } else {
            smallest_three(q[0], q[1], q[2], q[3])
        };
        let [r, g, b] = core::array::from_fn(|c| {
            srgb_to_linear((0.5 + SH_C0 * colors[usize::from(dc[t + c])]).clamp(0.0, 1.0))
        });
        let a = f32::from(dc[t + 3]);
        let opacity = if version >= 3 {
            (a / 204.0) * (a / 204.0)
        } else {
            a / 255.0
        };
        splats.push(Splat {
            position: Vec3::new(mean[0], mean[1], mean[2]),
            scale: Vec3::new(scale[0], scale[1], scale[2]),
            rotation: Quat::new(x, y, z, w).normalize(),
            color: LinearStraight::new(r, g, b, opacity),
        });
    }
    let harmonics = match meta.get("shN") {
        Some(sh) => Some(harmonics(sh, version, count, &mut file)?),
        None => None,
    };
    Ok(Splats { splats, harmonics })
}

/// The higher harmonics `sh` (its `meta.json` part) holds of `count`
/// splats: a palette of `count` entries, 64 a row, each its coefficients
/// band by band a texel each, their channels codebook indices; and a label
/// a splat, its palette entry, in two bytes (version 2) or three. A fourth
/// band is passed over.
fn harmonics(
    sh: &JsonValue,
    version: u32,
    count: usize,
    file: &mut impl FnMut(&str) -> Option<Vec<u8>>,
) -> Result<SplatHarmonics, SogError> {
    let field = |name: &'static str| sh.get(name).ok_or(SogError::Meta(name));
    let entries = field("count")?.as_f64().ok_or(SogError::Meta("count"))? as usize;
    let bands = field("bands")?.as_f64().ok_or(SogError::Meta("bands"))? as u32;
    let all = match bands {
        1..=3 => coefficients_of(bands),
        4 => Some(24),
        _ => None,
    }
    .ok_or(SogError::Meta("bands"))?;
    let degree = bands.min(SPLAT_DEGREE);
    let per = coefficients_of(degree).ok_or(SogError::Meta("bands"))?;
    let book: Vec<f32> = field("codebook")?
        .as_array()
        .ok_or(SogError::Meta("codebook"))?
        .iter()
        .map(|x| x.as_f64().map(|x| x as f32))
        .collect::<Option<_>>()
        .filter(|b: &Vec<f32>| b.len() >= 256)
        .ok_or(SogError::Meta("codebook"))?;
    let mut image = |k: usize, texels: usize| -> Result<(Vec<u8>, usize), SogError> {
        let name = field("files")?
            .as_array()
            .and_then(|f| f.get(k))
            .and_then(JsonValue::as_str)
            .ok_or(SogError::Meta("files"))?;
        let bytes = file(name).ok_or_else(|| SogError::Missing(name.into()))?;
        match decode_straight(&bytes) {
            Ok(img) if img.width as usize * img.height as usize >= texels => {
                Ok((img.rgba, img.width as usize))
            }
            _ => Err(SogError::Image(name.into())),
        }
    };
    let (palette, width) = image(0, entries * all)?;
    let (labels, _) = image(1, count)?;
    if width < 64 * all {
        return Err(SogError::Image("shN".into()));
    }
    let mut coefficients = Vec::with_capacity(count * per);
    for i in 0..count {
        let l = &labels[i * 4..i * 4 + 3];
        let mut label = usize::from(l[0]) | usize::from(l[1]) << 8;
        if version >= 3 {
            label |= usize::from(l[2]) << 16;
        }
        let label = label.min(entries.saturating_sub(1));
        let (u, v) = ((label % 64) * all, label / 64);
        for k in 0..per {
            let t = (v * width + u + k) * 4;
            coefficients.push(core::array::from_fn(|c| book[usize::from(palette[t + c])]));
        }
    }
    SplatHarmonics::new(degree, &coefficients).ok_or(SogError::Meta("shN"))
}

/// A version 3 turn, `w x y z`: a point of the unit ball in three bytes,
/// its distance from the middle a quarter turn of the half angle.
fn exp_map(r: u8, g: u8, b: u8) -> [f32; 4] {
    let p = [r, g, b].map(|c| (f32::from(c) - 128.0) / 127.0);
    let len = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt();
    let theta = core::f32::consts::FRAC_PI_2 * len;
    let k = if len > 0.0 { theta.sin() / len } else { 0.0 };
    [theta.cos(), p[0] * k, p[1] * k, p[2] * k]
}

/// A version 2 turn, `w x y z`: the three smallest of its components over
/// `±1/√2` in three bytes, the largest's place `tag - 252`, it made whole.
fn smallest_three(r: u8, g: u8, b: u8, tag: u8) -> [f32; 4] {
    const OTHERS: [[usize; 3]; 4] = [[1, 2, 3], [0, 2, 3], [0, 1, 3], [0, 1, 2]];
    let largest = usize::from(tag.saturating_sub(252).min(3));
    let c =
        [r, g, b].map(|c| (f32::from(c) / 255.0 * 2.0 - 1.0) * core::f32::consts::FRAC_1_SQRT_2);
    let mut q = [0.0; 4];
    for (k, &at) in OTHERS[largest].iter().enumerate() {
        q[at] = c[k];
    }
    q[largest] = (1.0 - c[0] * c[0] - c[1] * c[1] - c[2] * c[2])
        .max(0.0)
        .sqrt();
    q
}

/// A ZIP entry: its name, method, data and size unpacked.
type ZipEntry<'a> = (String, u16, &'a [u8], usize);

/// A ZIP archive's entries, from its central directory.
fn zip_entries(bytes: &[u8]) -> Result<Vec<ZipEntry<'_>>, SogError> {
    let u16_at = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or(SogError::Archive)
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or(SogError::Archive)
    };
    // The end of the central directory: its signature, its comment after.
    let end = (0..bytes.len().saturating_sub(21))
        .rev()
        .take(65_557)
        .find(|&at| bytes[at..at + 4] == [0x50, 0x4b, 0x05, 0x06])
        .ok_or(SogError::Archive)?;
    let count = usize::from(u16_at(end + 10)?);
    let mut at = u32_at(end + 16)? as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if u32_at(at)? != 0x0201_4b50 {
            return Err(SogError::Archive);
        }
        let method = u16_at(at + 10)?;
        let packed = u32_at(at + 20)? as usize;
        let size = u32_at(at + 24)? as usize;
        let name_len = usize::from(u16_at(at + 28)?);
        let extra = usize::from(u16_at(at + 30)?);
        let comment = usize::from(u16_at(at + 32)?);
        let local = u32_at(at + 42)? as usize;
        let name = bytes
            .get(at + 46..at + 46 + name_len)
            .ok_or(SogError::Archive)?;
        let name = String::from_utf8_lossy(name).into_owned();
        if u32_at(local)? != 0x0403_4b50 {
            return Err(SogError::Archive);
        }
        let start =
            local + 30 + usize::from(u16_at(local + 26)?) + usize::from(u16_at(local + 28)?);
        let data = bytes.get(start..start + packed).ok_or(SogError::Archive)?;
        entries.push((name, method, data, size));
        at += 46 + name_len + extra + comment;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests;
