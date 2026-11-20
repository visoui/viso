//! A 3D color lookup table, a look a grade maps each display color through:
//! made from a function, or read from an Adobe `.cube` file (3D or 1D, any
//! input domain), and drawn as a strip of its blue slices side by side.

use core::fmt;

/// A 3D color lookup table over display-encoded (sRGB) color in `[0, 1]`:
/// `size` points along each axis, red fastest, then green, then blue.
/// [`Renderer::create_color_lut`](crate::Renderer::create_color_lut)
/// uploads it for a [`Grade::lut`](super::Grade::lut) to name.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorLut {
    size: u32,
    points: Vec<[f32; 3]>,
}

impl ColorLut {
    /// The fewest points along an axis.
    pub const LEAST: u32 = 2;
    /// The most points along an axis: a strip of `64 × 64` texels by `64`.
    pub const MOST: u32 = 64;

    /// The table mapping each color to itself.
    pub fn identity(size: u32) -> ColorLut {
        ColorLut::from_fn(size, |c| c)
    }

    /// The table of `f` at `size` points along each axis (held to
    /// [`LEAST`](Self::LEAST)..=[`MOST`](Self::MOST)), its outputs held to
    /// `[0, 1]`.
    pub fn from_fn(size: u32, f: impl Fn([f32; 3]) -> [f32; 3]) -> ColorLut {
        let size = size.clamp(Self::LEAST, Self::MOST);
        let n = size as usize;
        let step = 1.0 / (size - 1) as f32;
        let mut points = Vec::with_capacity(n * n * n);
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let out = f([r as f32 * step, g as f32 * step, b as f32 * step]);
                    points.push(out.map(|v| v.clamp(0.0, 1.0)));
                }
            }
        }
        ColorLut { size, points }
    }

    /// The table a KTX2 3D texture holds: `size` texels along each side
    /// ([`LEAST`](Self::LEAST)..=[`MOST`](Self::MOST)), red along its width,
    /// green its height, blue its depth, each texel the display color the
    /// point maps to as stored (an sRGB format's bytes not decoded, floats
    /// held to `[0, 1]`).
    ///
    /// # Errors
    ///
    /// Bytes that are not a KTX2 file, a malformed one, or one that is not
    /// a cube of texels within the sizes.
    pub fn from_ktx2(bytes: &[u8]) -> Result<ColorLut, viso_image::AssetError> {
        let file = viso_image::Ktx2::parse(bytes)?;
        let (w, h) = file.size();
        let size = file.depth();
        if w != size
            || h != size
            || !(Self::LEAST..=Self::MOST).contains(&size)
            || file.faces() != 1
        {
            return Err(viso_image::AssetError::Decode(
                "the KTX2 file is not a 3D table of colors".into(),
            ));
        }
        let mut points = Vec::with_capacity((size * size * size) as usize);
        for b in 0..size {
            let slice = file.texels_f32(0, file.image_index(0, 0, 0, b))?;
            points.extend(
                slice
                    .iter()
                    .map(|t| [t[0], t[1], t[2]].map(|c| c.clamp(0.0, 1.0))),
            );
        }
        Ok(ColorLut { size, points })
    }

    /// The table an Adobe `.cube` file holds: a `LUT_3D_SIZE` of
    /// [`LEAST`](Self::LEAST)..=[`MOST`](Self::MOST), or a `LUT_1D_SIZE`
    /// curve per channel, made a 3D table of 33 points; a `DOMAIN_MIN` and
    /// `DOMAIN_MAX` other than `0` and `1` resampled onto `[0, 1]`.
    pub fn from_cube(text: &str) -> Result<ColorLut, CubeError> {
        let mut size3 = None;
        let mut size1 = None;
        let mut lo = [0.0f32; 3];
        let mut hi = [1.0f32; 3];
        let mut points: Vec<[f32; 3]> = Vec::new();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = || CubeError::BadLine(i + 1);
            let mut words = line.split_whitespace();
            let first = words.next().ok_or_else(bad)?;
            let three = |words: &mut dyn Iterator<Item = &str>| -> Option<[f32; 3]> {
                let mut v = [0.0; 3];
                for x in &mut v {
                    *x = words.next()?.parse().ok()?;
                }
                words.next().is_none().then_some(v)
            };
            match first {
                "TITLE" => {}
                "LUT_3D_SIZE" | "LUT_1D_SIZE" => {
                    let n: u32 = words.next().and_then(|w| w.parse().ok()).ok_or_else(bad)?;
                    if first == "LUT_3D_SIZE" {
                        size3 = Some(n);
                    } else {
                        size1 = Some(n);
                    }
                }
                "DOMAIN_MIN" => lo = three(&mut words).ok_or_else(bad)?,
                "DOMAIN_MAX" => hi = three(&mut words).ok_or_else(bad)?,
                // Other keywords (`LUT_3D_INPUT_RANGE`, a vendor's) are
                // left alone; a number starts a point.
                w if w.parse::<f32>().is_err() => {}
                _ => {
                    let point = three(&mut core::iter::once(first).chain(words));
                    points.push(point.ok_or_else(bad)?);
                }
            }
        }
        let table = match (size3, size1) {
            (Some(n), _) => {
                if !(Self::LEAST..=Self::MOST).contains(&n) {
                    return Err(CubeError::BadSize(n));
                }
                let expected = (n * n * n) as usize;
                if points.len() != expected {
                    return Err(CubeError::WrongCount {
                        expected,
                        found: points.len(),
                    });
                }
                ColorLut { size: n, points }
            }
            (None, Some(n)) => {
                if n < 2 {
                    return Err(CubeError::BadSize(n));
                }
                if points.len() != n as usize {
                    return Err(CubeError::WrongCount {
                        expected: n as usize,
                        found: points.len(),
                    });
                }
                let curve = |c: usize, x: f32| {
                    let x = x.clamp(0.0, 1.0) * (n - 1) as f32;
                    let i = (x.floor() as usize).min(n as usize - 2);
                    let f = x - i as f32;
                    points[i][c] + (points[i + 1][c] - points[i][c]) * f
                };
                let unit = [0.0; 3] == lo && [1.0; 3] == hi;
                return Ok(ColorLut::from_fn(33, |c| {
                    let x = if unit { c } else { remap(c, lo, hi) };
                    [curve(0, x[0]), curve(1, x[1]), curve(2, x[2])]
                }));
            }
            (None, None) => return Err(CubeError::MissingSize),
        };
        let table = ColorLut {
            points: table
                .points
                .into_iter()
                .map(|p| p.map(|v| v.clamp(0.0, 1.0)))
                .collect(),
            ..table
        };
        if [0.0; 3] == lo && [1.0; 3] == hi {
            return Ok(table);
        }
        Ok(ColorLut::from_fn(table.size, |c| {
            table.sample(remap(c, lo, hi))
        }))
    }

    /// Its points along each axis.
    pub fn size(&self) -> u32 {
        self.size
    }

    /// Its points, red fastest, then green, then blue.
    pub fn points(&self) -> &[[f32; 3]] {
        &self.points
    }

    /// What it maps `rgb` to, trilinearly between its points.
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size as usize;
        let x = rgb.map(|v| v.clamp(0.0, 1.0) * (n - 1) as f32);
        let i = x.map(|v| (v.floor() as usize).min(n - 2));
        let f: [f32; 3] = core::array::from_fn(|k| x[k] - i[k] as f32);
        let at = |r: usize, g: usize, b: usize| self.points[(b * n + g) * n + r];
        let lerp = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
            core::array::from_fn(|k| a[k] + (b[k] - a[k]) * t)
        };
        let [r, g, b] = i;
        let c00 = lerp(at(r, g, b), at(r + 1, g, b), f[0]);
        let c10 = lerp(at(r, g + 1, b), at(r + 1, g + 1, b), f[0]);
        let c01 = lerp(at(r, g, b + 1), at(r + 1, g, b + 1), f[0]);
        let c11 = lerp(at(r, g + 1, b + 1), at(r + 1, g + 1, b + 1), f[0]);
        lerp(lerp(c00, c10, f[1]), lerp(c01, c11, f[1]), f[2])
    }

    /// Its texels as a strip of its blue slices side by side, `size²` wide
    /// and `size` tall, eight bits a channel, alpha opaque.
    pub(crate) fn strip(&self) -> Vec<u8> {
        let n = self.size as usize;
        let mut bytes = vec![0u8; n * n * n * 4];
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    let p = self.points[(b * n + g) * n + r];
                    let at = (g * n * n + b * n + r) * 4;
                    for k in 0..3 {
                        bytes[at + k] = (p[k] * 255.0 + 0.5) as u8;
                    }
                    bytes[at + 3] = 255;
                }
            }
        }
        bytes
    }
}

/// `c` in a `.cube` file's input domain `lo..=hi`, onto `[0, 1]`.
fn remap(c: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> [f32; 3] {
    core::array::from_fn(|k| (c[k] - lo[k]) / (hi[k] - lo[k]).max(1e-6))
}

/// Why a `.cube` file is not a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CubeError {
    /// It names neither a `LUT_3D_SIZE` nor a `LUT_1D_SIZE`.
    MissingSize,
    /// Its size is out of range.
    BadSize(u32),
    /// The line, from one, is not a keyword or three numbers.
    BadLine(usize),
    /// It holds a number of points other than its size says.
    WrongCount { expected: usize, found: usize },
}

impl fmt::Display for CubeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CubeError::MissingSize => write!(f, "no LUT_3D_SIZE or LUT_1D_SIZE"),
            CubeError::BadSize(n) => write!(f, "a size of {n} is out of range"),
            CubeError::BadLine(l) => write!(f, "line {l} is not a keyword or three numbers"),
            CubeError::WrongCount { expected, found } => {
                write!(f, "{found} points where the size says {expected}")
            }
        }
    }
}

impl std::error::Error for CubeError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3], e: f32) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() <= e)
    }

    #[test]
    fn an_identity_maps_each_color_to_itself_between_its_points() {
        let id = ColorLut::identity(17);
        for c in [[0.0, 0.0, 0.0], [0.3, 0.7, 0.55], [1.0, 0.2, 1.0]] {
            assert!(close(id.sample(c), c, 1e-5), "{c:?}");
        }
        assert_eq!(ColorLut::identity(1).size(), ColorLut::LEAST);
        assert_eq!(ColorLut::identity(500).size(), ColorLut::MOST);
    }

    #[test]
    fn a_cube_file_reads_as_its_points_and_its_errors_say_where() {
        let mut text = String::from("# a warm look\nTITLE \"warm\"\nLUT_3D_SIZE 2\n\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    let (r, g, b) = (r as f32, g as f32, b as f32);
                    text += &format!("{} {g} {}\n", (r * 0.8 + 0.2), b * 0.9);
                }
            }
        }
        let lut = ColorLut::from_cube(&text).unwrap();
        assert_eq!(lut.size(), 2);
        assert!(close(lut.sample([0.5, 0.5, 0.5]), [0.6, 0.5, 0.45], 1e-5));
        assert_eq!(
            ColorLut::from_cube("LUT_3D_SIZE 2\n0 0 0\n"),
            Err(CubeError::WrongCount {
                expected: 8,
                found: 1
            })
        );
        assert_eq!(ColorLut::from_cube("0 0 0\n"), Err(CubeError::MissingSize));
        assert_eq!(
            ColorLut::from_cube("LUT_3D_SIZE 2\n0 0\n"),
            Err(CubeError::BadLine(2))
        );
        assert_eq!(
            ColorLut::from_cube("LUT_3D_SIZE 99\n"),
            Err(CubeError::BadSize(99))
        );
    }

    #[test]
    fn a_curve_and_a_wide_domain_become_a_table_over_unit_color() {
        // A 1D curve squaring red alone.
        let mut text = String::from("LUT_1D_SIZE 5\n");
        for i in 0..5 {
            let x = i as f32 / 4.0;
            text += &format!("{} {x} {x}\n", x * x);
        }
        let lut = ColorLut::from_cube(&text).unwrap();
        assert_eq!(lut.size(), 33);
        assert!(close(lut.sample([0.5, 0.5, 0.5]), [0.25, 0.5, 0.5], 0.01));
        // An identity over 0..2: unit color lands half way along it.
        let mut text = String::from("LUT_3D_SIZE 2\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n");
        for b in 0..2 {
            for g in 0..2 {
                for r in 0..2 {
                    text += &format!("{r} {g} {b}\n");
                }
            }
        }
        let lut = ColorLut::from_cube(&text).unwrap();
        assert!(close(lut.sample([1.0, 0.5, 0.0]), [0.5, 0.25, 0.0], 1e-5));
    }

    #[test]
    fn the_strip_lays_the_blue_slices_side_by_side() {
        let lut = ColorLut::identity(4);
        let strip = lut.strip();
        assert_eq!(strip.len(), 16 * 4 * 4);
        // Red 1/3, green 2/3, blue 1 at x = 3 * 4 + 1, y = 2.
        let at = (2 * 16 + 13) * 4;
        assert_eq!(&strip[at..at + 4], &[85, 170, 255, 255]);
    }
}
