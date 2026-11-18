//! Radiance RGBE (`.hdr`, `.pic`): a text header, a resolution line, then
//! scanlines of four bytes per pixel — three mantissas sharing one exponent —
//! run-length encoded per channel, in the older run-of-pixels form, or flat.
//!
//! The header's `FORMAT` is `32-bit_rle_rgbe`, or `32-bit_rle_xyze` whose
//! CIE XYZ is converted to Rec. 709 primaries, equal-energy white staying
//! white as Radiance has it. `EXPOSURE` is not applied: the values are the
//! ones the file stores, as other readers show them. Any of the eight
//! resolution-line orientations turns upright, rows top first.

use super::HdrImage;
use crate::raster::{AssetError, check_size};

fn bad(why: &str) -> AssetError {
    AssetError::Decode(format!("the Radiance file {why}"))
}

/// Whether `bytes` start with `#?` and a program name on the first line.
pub(super) fn is_radiance(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(b"#?") else {
        return false;
    };
    let name: &[u8] = match rest.iter().position(|&b| b == b'\n') {
        Some(end) => &rest[..end],
        None => rest,
    };
    let name = name.strip_suffix(b"\r").unwrap_or(name);
    !name.is_empty() && name.len() <= 64 && name.iter().all(u8::is_ascii_graphic)
}

/// Decodes a Radiance RGBE file: alpha is 1.
///
/// # Errors
///
/// A malformed header or scanline, a format other than RGBE or XYZE, or an
/// image past the limits.
pub fn decode(bytes: &[u8]) -> Result<HdrImage, AssetError> {
    if !is_radiance(bytes) {
        return Err(bad("has no `#?` signature"));
    }
    let (header, mut at) = header(bytes)?;
    let line_end = bytes[at..]
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| bad("has no resolution line"))?;
    let orientation = Orientation::parse(&bytes[at..at + line_end])?;
    at += line_end + 1;
    let (width, height) = orientation.size();
    let (w, h) = check_size(width, height)?;

    // Scanlines run along the minor axis; each decodes to its RGBE bytes.
    let (lines, length) = (orientation.major.count, orientation.minor.count);
    let mut rgbe = vec![[0u8; 4]; lines * length];
    let mut reader = Scanlines {
        bytes,
        at,
        previous: [0; 4],
    };
    for line in rgbe.chunks_exact_mut(length) {
        reader.line(line)?;
    }

    let table = exponents();
    let to_rgb = |p: [u8; 4]| -> [f32; 3] {
        if p[3] == 0 {
            return [0.0; 3];
        }
        // The mantissa read at the middle of its step, as Radiance does.
        let f = table[usize::from(p[3])];
        let c = |m: u8| (f32::from(m) + 0.5) * f;
        [c(p[0]), c(p[1]), c(p[2])]
    };
    let xyz = header.xyz;
    let mut texels = vec![[0.0, 0.0, 0.0, 1.0]; lines * length];
    for (i, line) in rgbe.chunks_exact(length).enumerate() {
        for (j, &p) in line.iter().enumerate() {
            let [x, y] = orientation.place(i, j);
            let mut rgb = to_rgb(p);
            if xyz {
                rgb = xyz_to_rec709(rgb);
            }
            texels[y * width + x][..3].copy_from_slice(&rgb);
        }
    }
    Ok(HdrImage {
        width: w,
        height: h,
        texels,
    })
}

/// What the header says that matters to the pixels.
struct Header {
    /// The pixels are CIE XYZ, not RGB.
    xyz: bool,
}

/// The header's settings and where the resolution line starts: lines after
/// the signature up to an empty one.
fn header(bytes: &[u8]) -> Result<(Header, usize), AssetError> {
    let mut at = 0;
    let mut format = None;
    let mut first = true;
    loop {
        let end = bytes[at..]
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| bad("header has no end"))?;
        let line = &bytes[at..at + end];
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        at += end + 1;
        if first {
            first = false;
            continue;
        }
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix(b"FORMAT=") {
            format = Some(value.trim_ascii().to_vec());
        }
    }
    let xyz = match format.as_deref() {
        None | Some(b"32-bit_rle_rgbe") => false,
        Some(b"32-bit_rle_xyze") => true,
        Some(other) => {
            return Err(bad(&format!(
                "is in format {:?}, not RGBE or XYZE",
                String::from_utf8_lossy(other)
            )));
        }
    };
    Ok((Header { xyz }, at))
}

/// One axis of the resolution line: which image axis, which way, how many.
#[derive(Clone, Copy)]
struct Axis {
    /// The X axis (left to right when increasing), else Y (bottom to top
    /// when increasing).
    x: bool,
    increasing: bool,
    count: usize,
}

/// The resolution line: scanlines along the major axis, pixels within one
/// along the minor.
struct Orientation {
    major: Axis,
    minor: Axis,
}

impl Orientation {
    fn parse(line: &[u8]) -> Result<Orientation, AssetError> {
        let text = std::str::from_utf8(line).map_err(|_| bad("resolution line is not text"))?;
        let words: Vec<&str> = text.split_ascii_whitespace().collect();
        let axis = |sign_axis: &str, count: &str| -> Result<Axis, AssetError> {
            let (increasing, x) = match sign_axis {
                "+X" => (true, true),
                "-X" => (false, true),
                "+Y" => (true, false),
                "-Y" => (false, false),
                _ => return Err(bad(&format!("resolution line {text:?} is not understood"))),
            };
            let count = count
                .parse::<usize>()
                .map_err(|_| bad(&format!("resolution line {text:?} is not understood")))?;
            Ok(Axis {
                x,
                increasing,
                count,
            })
        };
        let [a, an, b, bn] = words[..] else {
            return Err(bad(&format!("resolution line {text:?} is not understood")));
        };
        let (major, minor) = (axis(a, an)?, axis(b, bn)?);
        if major.x == minor.x {
            return Err(bad(&format!(
                "resolution line {text:?} names one axis twice"
            )));
        }
        Ok(Orientation { major, minor })
    }

    /// Width and height.
    fn size(&self) -> (usize, usize) {
        if self.major.x {
            (self.major.count, self.minor.count)
        } else {
            (self.minor.count, self.major.count)
        }
    }

    /// The column and row (top first) of pixel `j` of scanline `i`.
    fn place(&self, i: usize, j: usize) -> [usize; 2] {
        let along = |axis: Axis, k: usize| {
            let k = if axis.increasing {
                k
            } else {
                axis.count - 1 - k
            };
            // Y increases upward; rows count down from the top.
            if axis.x { k } else { axis.count - 1 - k }
        };
        let (a, b) = (along(self.major, i), along(self.minor, j));
        if self.major.x { [a, b] } else { [b, a] }
    }
}

/// The scanlines after the header, read one at a time.
struct Scanlines<'a> {
    bytes: &'a [u8],
    at: usize,
    /// The last pixel read, which an old-style run repeats.
    previous: [u8; 4],
}

impl Scanlines<'_> {
    fn byte(&mut self) -> Result<u8, AssetError> {
        let b = *self.bytes.get(self.at).ok_or_else(|| bad("is cut short"))?;
        self.at += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&[u8], AssetError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| bad("is cut short"))?;
        let run = &self.bytes[self.at..end];
        self.at = end;
        Ok(run)
    }

    /// Fills `line` with the next scanline's pixels.
    fn line(&mut self, line: &mut [[u8; 4]]) -> Result<(), AssetError> {
        let n = line.len();
        let next = self.bytes.get(self.at..self.at + 4);
        if let Some(&[2, 2, hi, lo]) = next
            && (8..=0x7fff).contains(&n)
            && hi & 0x80 == 0
        {
            if usize::from(hi) << 8 | usize::from(lo) != n {
                return Err(bad("has a scanline of the wrong length"));
            }
            self.at += 4;
            return self.planar(line);
        }
        self.pixels(line)
    }

    /// A scanline as four run-length encoded channels in turn.
    fn planar(&mut self, line: &mut [[u8; 4]]) -> Result<(), AssetError> {
        let n = line.len();
        for c in 0..4 {
            let mut x = 0;
            while x < n {
                let count = self.byte()?;
                if count > 128 {
                    let run = usize::from(count - 128);
                    let value = self.byte()?;
                    let to = line
                        .get_mut(x..x + run)
                        .ok_or_else(|| bad("has a run past its scanline"))?;
                    for p in to {
                        p[c] = value;
                    }
                    x += run;
                } else {
                    let run = usize::from(count);
                    if run == 0 {
                        return Err(bad("has an empty run"));
                    }
                    if x + run > n {
                        return Err(bad("has a run past its scanline"));
                    }
                    let values = self.take(run)?;
                    for (p, &v) in line[x..x + run].iter_mut().zip(values) {
                        p[c] = v;
                    }
                    x += run;
                }
            }
        }
        self.previous = line[n - 1];
        Ok(())
    }

    /// A scanline of whole pixels, where a pixel `1, 1, 1, n` repeats the one
    /// before it `n` times, each further such pixel in a row a byte higher.
    fn pixels(&mut self, line: &mut [[u8; 4]]) -> Result<(), AssetError> {
        let n = line.len();
        let mut x = 0;
        let mut shift = 0u32;
        while x < n {
            let p: [u8; 4] = self.take(4)?.try_into().unwrap_or_default();
            if p[..3] == [1, 1, 1] {
                if shift > 16 {
                    return Err(bad("has a run past its scanline"));
                }
                let run = usize::from(p[3]) << shift;
                if x + run > n {
                    return Err(bad("has a run past its scanline"));
                }
                line[x..x + run].fill(self.previous);
                x += run;
                shift += 8;
            } else {
                line[x] = p;
                self.previous = p;
                x += 1;
                shift = 0;
            }
        }
        Ok(())
    }
}

/// `2^(e - 136)` for every exponent byte: the scale of a mantissa byte.
fn exponents() -> [f32; 256] {
    let mut table = [0.0f32; 256];
    for (e, v) in table.iter_mut().enumerate() {
        *v = (2.0f64).powi(e as i32 - 136) as f32;
    }
    table
}

/// CIE XYZ as linear RGB in Rec. 709 primaries, the white point equal
/// energy so that `X = Y = Z` stays neutral.
fn xyz_to_rec709([x, y, z]: [f32; 3]) -> [f32; 3] {
    const M: [[f32; 3]; 3] = xyz_to_rgb_matrix();
    let row = |r: [f32; 3]| r[0] * x + r[1] * y + r[2] * z;
    [row(M[0]), row(M[1]), row(M[2])]
}

/// The XYZ to RGB matrix for Rec. 709 primaries and an equal-energy white.
const fn xyz_to_rgb_matrix() -> [[f32; 3]; 3] {
    // The inverse of the RGB to XYZ matrix whose columns are the primaries'
    // XYZ, each scaled so that RGB (1, 1, 1) is XYZ (1, 1, 1).
    [
        [2.689_655_2, -1.275_862_1, -0.413_793_1],
        [-1.022_108_2, 1.978_286_6, 0.043_821_556],
        [0.061_224_49, -0.224_489_8, 1.163_265_3],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of `pixels` (`w × h` RGBE, rows top first) under `header`
    /// lines, each scanline written as `write` says.
    fn file(
        w: usize,
        h: usize,
        pixels: &[[u8; 4]],
        header: &str,
        write: fn(&[[u8; 4]], &mut Vec<u8>),
    ) -> Vec<u8> {
        let mut out = format!("#?RADIANCE\n{header}\n-Y {h} +X {w}\n").into_bytes();
        for line in pixels.chunks_exact(w) {
            write(line, &mut out);
        }
        out
    }

    fn flat(line: &[[u8; 4]], out: &mut Vec<u8>) {
        for p in line {
            out.extend_from_slice(p);
        }
    }

    /// Each channel in runs where it repeats, literals where it does not.
    fn planar(line: &[[u8; 4]], out: &mut Vec<u8>) {
        out.extend_from_slice(&[2, 2, (line.len() >> 8) as u8, line.len() as u8]);
        for c in 0..4 {
            let values: Vec<u8> = line.iter().map(|p| p[c]).collect();
            let mut x = 0;
            while x < values.len() {
                let run = values[x..]
                    .iter()
                    .take(127)
                    .take_while(|&&v| v == values[x])
                    .count();
                if run >= 3 {
                    out.extend_from_slice(&[128 + run as u8, values[x]]);
                    x += run;
                } else {
                    let n = (values.len() - x).min(128).min(run.max(2));
                    out.push(n as u8);
                    out.extend_from_slice(&values[x..x + n]);
                    x += n;
                }
            }
        }
    }

    /// A pixel then runs of it, the old way.
    fn old_runs(line: &[[u8; 4]], out: &mut Vec<u8>) {
        out.extend_from_slice(&line[0]);
        let rest = line.len() - 1;
        assert!(rest < 256 * 256 && line.iter().all(|p| *p == line[0]));
        // `rest = lo + hi · 256`: the low run first, then the high one.
        out.extend_from_slice(&[1, 1, 1, (rest & 0xff) as u8]);
        out.extend_from_slice(&[1, 1, 1, (rest >> 8) as u8]);
    }

    fn pixels(w: usize, h: usize) -> Vec<[u8; 4]> {
        (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                [
                    (x * 7) as u8,
                    (y * 13) as u8,
                    if x < w / 2 { 200 } else { 9 },
                    128 + (y % 3) as u8,
                ]
            })
            .collect()
    }

    fn value(p: [u8; 4]) -> [f32; 4] {
        if p[3] == 0 {
            return [0.0, 0.0, 0.0, 1.0];
        }
        let f = (2.0f32).powi(i32::from(p[3]) - 136);
        let c = |m: u8| (f32::from(m) + 0.5) * f;
        [c(p[0]), c(p[1]), c(p[2]), 1.0]
    }

    #[test]
    fn planar_and_flat_scanlines_decode_alike() {
        let (w, h) = (40, 5);
        let px = pixels(w, h);
        let want: Vec<[f32; 4]> = px.iter().map(|&p| value(p)).collect();
        for write in [flat as fn(&[[u8; 4]], &mut Vec<u8>), planar] {
            let bytes = file(w, h, &px, "FORMAT=32-bit_rle_rgbe\nEXPOSURE=2.0\n", write);
            let image = decode(&bytes).expect("decodes");
            assert_eq!((image.width, image.height), (40, 5));
            assert_eq!(image.texels, want);
            assert_eq!(super::super::decode_hdr(&bytes).unwrap(), image);
        }
        // A line too short for the planar form is flat.
        let px = pixels(5, 2);
        let image = decode(&file(5, 2, &px, "", flat)).unwrap();
        assert_eq!(image.texels[7], value(px[7]));
    }

    #[test]
    fn old_style_runs_repeat_the_pixel_before() {
        let (w, h) = (300, 2);
        let px = vec![[10, 20, 30, 130]; w * h];
        let image = decode(&file(w, h, &px, "", old_runs)).expect("decodes");
        assert!(image.texels.iter().all(|t| *t == value([10, 20, 30, 130])));
    }

    #[test]
    fn every_orientation_turns_upright() {
        // A 3 × 2 image: pixel value = its index, top-left first.
        let (w, h) = (3usize, 2usize);
        let upright: Vec<[u8; 4]> = (0..6).map(|i| [i as u8 * 10 + 1, 0, 0, 136]).collect();
        let cases = [
            ("-Y 2 +X 3", false, false, false),
            ("+Y 2 +X 3", false, true, false),
            ("-Y 2 -X 3", false, false, true),
            ("+Y 2 -X 3", false, true, true),
            ("+X 3 -Y 2", true, false, false),
            ("+X 3 +Y 2", true, true, false),
            ("-X 3 -Y 2", true, false, true),
            ("-X 3 +Y 2", true, true, true),
        ];
        for (line, columns, flip_y, flip_x) in cases {
            let at = |x: usize, y: usize| {
                let x = if flip_x { w - 1 - x } else { x };
                let y = if flip_y { h - 1 - y } else { y };
                upright[y * w + x]
            };
            let mut stored = Vec::new();
            if columns {
                for x in 0..w {
                    for y in 0..h {
                        stored.push(at(x, y));
                    }
                }
            } else {
                for y in 0..h {
                    for x in 0..w {
                        stored.push(at(x, y));
                    }
                }
            }
            let mut bytes = format!("#?RGBE\n\n{line}\n").into_bytes();
            flat(&stored, &mut bytes);
            let image = decode(&bytes).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!((image.width, image.height), (3, 2), "{line}");
            let got: Vec<[f32; 4]> = image.texels;
            let want: Vec<[f32; 4]> = upright.iter().map(|&p| value(p)).collect();
            assert_eq!(got, want, "{line}");
        }
    }

    #[test]
    fn xyz_white_stays_white_and_other_formats_are_refused() {
        let px = vec![[128, 128, 128, 129]; 4];
        let image = decode(&file(2, 2, &px, "FORMAT=32-bit_rle_xyze\n", flat)).unwrap();
        let [r, g, b, a] = image.texels[0];
        let v = value(px[0])[0];
        for c in [r, g, b] {
            assert!((c - v).abs() < 1e-5 * v, "{:?}", image.texels[0]);
        }
        assert_eq!(a, 1.0);
        assert!(decode(&file(2, 2, &px, "FORMAT=48-bit_float\n", flat)).is_err());
    }

    #[test]
    fn malformed_files_are_errors() {
        let (w, h) = (40, 6);
        let bytes = file(w, h, &pixels(w, h), "FORMAT=32-bit_rle_rgbe\n", planar);
        for end in 0..bytes.len() {
            assert!(decode(&bytes[..end]).is_err(), "{end}");
        }
        for (i, flip) in (0..bytes.len()).map(|i| (i, 1u8 << (i % 8))) {
            let mut b = bytes.clone();
            b[i] ^= flip;
            let _ = decode(&b);
        }
        for res in [
            "-Y 0 +X 4",
            "-Y 4 +X 99999999",
            "-Y 4 -Y 4",
            "-Y 4",
            "-Y x +X 4",
            "-Z 4 +X 4",
        ] {
            let bytes = format!("#?RADIANCE\n\n{res}\n").into_bytes();
            assert!(decode(&bytes).is_err(), "{res}");
        }
        assert!(matches!(
            decode(b"#?RADIANCE\n\n-Y 100000 +X 100000\n"),
            Err(AssetError::TooLarge { .. })
        ));
        // A run past the line, a zero-length literal.
        let mut b = b"#?RADIANCE\n\n-Y 1 +X 8\n".to_vec();
        b.extend_from_slice(&[2, 2, 0, 8, 128 + 9, 1]);
        assert!(decode(&b).is_err());
        let mut b = b"#?RADIANCE\n\n-Y 1 +X 8\n".to_vec();
        b.extend_from_slice(&[2, 2, 0, 8, 0]);
        assert!(decode(&b).is_err());
    }

    #[test]
    fn a_file_another_program_wrote_decodes() {
        // 36 × 6, run-length encoded by FFmpeg's encoder; its own decoder
        // gives each value half a mantissa step less, having no rounding
        // offset, and agrees otherwise.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/hdr/ffmpeg_rle.hdr"
        );
        let image = decode(&std::fs::read(path).expect("the fixture")).expect("decodes");
        assert_eq!((image.width, image.height), (36, 6));
        assert_eq!(
            image.texels[0],
            [0.994_140_6, 0.001_953_125, 0.001_953_125, 1.0]
        );
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for b in image.texels.iter().flatten().flat_map(|v| v.to_le_bytes()) {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
        assert_eq!(hash, 0x649f_27da_bf37_0985);
    }

    /// Decodes a large run-length encoded file and prints the rate.
    /// `cargo test --release -p viso-image radiance_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn radiance_speed() {
        let (w, h) = (3840usize, 2160usize);
        // A smooth image: runs where a channel holds, literals elsewhere.
        let px: Vec<[u8; 4]> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let n = ((x.wrapping_mul(0x9e37_79b9) ^ y.wrapping_mul(0x85eb_ca6b)) >> 9) & 3;
                [
                    (128 + x / 32 + n) as u8,
                    (128 + y / 20) as u8,
                    200,
                    129 + (x / 1000) as u8,
                ]
            })
            .collect();
        let bytes = file(w, h, &px, "FORMAT=32-bit_rle_rgbe\n", planar);
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let image = decode(&bytes).expect("decodes");
            best = best.min(t.elapsed().as_secs_f64());
            assert_eq!(image.texels.len(), w * h);
        }
        let out = (w * h * 16) as f64 / 1e6;
        println!(
            "Radiance RLE {w}x{h}, {:.1} MB in: {:.1} ms, {:.0} MB/s of f32 texels ({:.0} Mpx/s)",
            bytes.len() as f64 / 1e6,
            best * 1e3,
            out / best,
            (w * h) as f64 / best / 1e6
        );
    }
}
