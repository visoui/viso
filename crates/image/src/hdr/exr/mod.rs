//! OpenEXR: linear-light float images in scanline or tiled parts, each
//! chunk of scanlines or tile compressed on its own.
//!
//! A single-part file decodes its part; a multi-part file the first part
//! whose channels make an image, or the one [`decode_layer`] names. Deep
//! parts are refused. A tiled part decodes its full-resolution level; the
//! reduced levels of a mipmapped or ripmapped one are not read.
//!
//! The image is the part's data window — the pixels the file stores — not
//! its display window: [`HdrImage::width`] and [`HdrImage::height`] are the
//! data window's, its top-left texel the window's minimum corner.
//!
//! Channels may be HALF, FLOAT or UINT (read as its value). Chunks may be
//! uncompressed or compressed with RLE, ZIPS, ZIP, PIZ, PXR24, B44, B44A,
//! DWAA or DWAB, in any line order. A layer is a set of channels sharing a
//! name prefix (`R`, `G`, `B`, `A` in the unnamed layer, `diffuse.R` and so
//! on in a named one) and makes an image when it has a color channel:
//!
//! - `R`, `G`, `B`: color as stored; a missing one is 0.
//! - `Y` alone: gray, `R = G = B = Y`.
//! - `Y`, `RY`, `BY`: luminance and chroma, converted to RGB with the
//!   part's chromaticities (Rec. 709 when it states none). Chroma sampled
//!   every second pixel both ways is reconstructed with the format's own
//!   filter; chroma at any other sampling is interpolated bilinearly.
//! - `A`: alpha, premultiplied by the format's convention and kept as
//!   stored; 1 when missing.
//!
//! Another channel subsampled in x or y is interpolated bilinearly to the
//! full resolution.

mod b44;
mod dwa;
mod header;
mod huffman;
mod piz;
mod pxr24;
mod rle;
mod yca;
mod zip;

pub(crate) use header::MAGIC;

use header::{Channel, Compression, File, Part, Sample};
use miniz_oxide::inflate::core::DecompressorOxide;

use super::{HdrImage, f16_to_f32, f32_to_f16_clamped};
use crate::raster::{AssetError, check_size};

fn bad(why: &str) -> AssetError {
    AssetError::Decode(format!("the EXR {why}"))
}

/// The most bytes one chunk may decompress to: well past any real file's
/// (a 16384-wide strip of 256 lines of four float channels is 64 MiB), so
/// that a header claiming more is refused before it is allocated.
const MAX_CHUNK_BYTES: usize = 256 << 20;

/// Decodes the first image of an OpenEXR file: the unnamed layer of its
/// first part that has one, else its first named layer.
///
/// # Errors
///
/// A malformed file, one with no image layer, an unsupported compression,
/// or an image past the limits.
pub fn decode(bytes: &[u8]) -> Result<HdrImage, AssetError> {
    let (width, height, texels) = decode_as::<f32>(bytes, None)?;
    Ok(HdrImage {
        width,
        height,
        texels,
    })
}

/// Decodes the layer named `layer`, one [`layers`] lists: a channel prefix
/// (`diffuse` for `diffuse.R`, `diffuse.G` …), the empty name for the
/// unnamed layer, or in a multi-part file the name of a part, meaning its
/// unnamed layer.
///
/// # Errors
///
/// As [`decode`], and when the file has no such layer.
pub fn decode_layer(bytes: &[u8], layer: &str) -> Result<HdrImage, AssetError> {
    let (width, height, texels) = decode_as::<f32>(bytes, Some(layer))?;
    Ok(HdrImage {
        width,
        height,
        texels,
    })
}

/// The layers of a file that make an image, in the order [`decode`] tries
/// them: each part's unnamed layer — named `""`, or its part's name in a
/// multi-part file — then its named layers.
///
/// # Errors
///
/// A malformed header.
pub fn layers(bytes: &[u8]) -> Result<Vec<String>, AssetError> {
    let file = header::read(bytes)?;
    Ok(image_layers(&file).into_iter().map(|l| l.name).collect())
}

/// Decodes the first image as [`decode`] does, to binary16 texels: HALF
/// channels keep their bits exactly, FLOAT and UINT ones round to nearest
/// even, finite values past the range clamped to ±65504 — the texels of an
/// `Rgba16Float` texture without a float image in between.
///
/// # Errors
///
/// As [`decode`].
pub fn decode_half(bytes: &[u8]) -> Result<(u32, u32, Vec<[u16; 4]>), AssetError> {
    decode_as::<u16>(bytes, None)
}

/// A texel component the decoder writes: `f32`, or binary16 bits.
trait Texel: Copy + Send + Sync + 'static {
    const ZERO: Self;
    const ONE: Self;
    fn half(bits: u16) -> Self;
    fn float(v: f32) -> Self;
}

impl Texel for f32 {
    const ZERO: f32 = 0.0;
    const ONE: f32 = 1.0;

    #[inline(always)]
    fn half(bits: u16) -> f32 {
        f16_to_f32(bits)
    }

    #[inline(always)]
    fn float(v: f32) -> f32 {
        v
    }
}

impl Texel for u16 {
    const ZERO: u16 = 0;
    const ONE: u16 = 0x3c00;

    #[inline(always)]
    fn half(bits: u16) -> u16 {
        bits
    }

    #[inline(always)]
    fn float(v: f32) -> u16 {
        f32_to_f16_clamped(v)
    }
}

/// How a layer's channels become color.
#[derive(Clone, Copy, Debug)]
enum Colors {
    /// Channel indices of R, G and B.
    Rgb([Option<usize>; 3]),
    /// Y.
    Gray(usize),
    /// Y, RY, BY.
    Yca([usize; 3]),
}

/// A layer that makes an image.
#[derive(Clone, Debug)]
struct Layer {
    part: usize,
    /// The name [`layers`] lists.
    name: String,
    /// The unnamed layer of its part.
    unnamed: bool,
    colors: Colors,
    alpha: Option<usize>,
}

/// Every image layer of the file's readable parts, in order.
fn image_layers(file: &File) -> Vec<Layer> {
    let mut list = Vec::new();
    for (p, part) in file.parts.iter().enumerate() {
        if part.deep || part.unknown_type.is_some() {
            continue;
        }
        // Channel indices by prefix, the unnamed layer first.
        let mut groups: Vec<(&str, [Option<usize>; 7])> = Vec::new();
        // Each group's place by its prefix: a file may list many channels.
        let mut by_prefix = std::collections::HashMap::<&str, usize>::new();
        for (i, c) in part.channels.iter().enumerate() {
            let (prefix, base) = c.name.rsplit_once('.').unwrap_or(("", &c.name));
            let slot = match base {
                "R" => 0,
                "G" => 1,
                "B" => 2,
                "A" => 3,
                "Y" => 4,
                "RY" => 5,
                "BY" => 6,
                _ => continue,
            };
            let group = *by_prefix.entry(prefix).or_insert_with(|| {
                groups.push((prefix, [None; 7]));
                groups.len() - 1
            });
            groups[group].1[slot] = Some(i);
        }
        groups.sort_by_key(|(prefix, _)| !prefix.is_empty());
        for (prefix, [r, g, b, a, y, ry, by]) in groups {
            let colors = if r.is_some() || g.is_some() || b.is_some() {
                Colors::Rgb([r, g, b])
            } else if let (Some(y), Some(ry), Some(by)) = (y, ry, by) {
                Colors::Yca([y, ry, by])
            } else if let Some(y) = y {
                Colors::Gray(y)
            } else {
                continue;
            };
            let unnamed = prefix.is_empty();
            let name = if unnamed && file.multipart {
                part.name.clone().unwrap_or_default()
            } else {
                prefix.to_owned()
            };
            list.push(Layer {
                part: p,
                name,
                unnamed,
                colors,
                alpha: a,
            });
        }
    }
    list
}

/// The layer `wanted` names, or the first.
fn choose(file: &File, wanted: Option<&str>) -> Result<Layer, AssetError> {
    let layers = image_layers(file);
    let found = match wanted {
        None => layers.first(),
        Some(name) => layers
            .iter()
            .find(|l| l.name == name || (name.is_empty() && l.unnamed)),
    };
    if let Some(layer) = found {
        return Ok(layer.clone());
    }
    if file.parts.iter().all(|p| p.deep) {
        return Err(bad("holds deep data, which this decoder does not read"));
    }
    let names: Vec<String> = layers.iter().map(|l| format!("{:?}", l.name)).collect();
    Err(match wanted {
        Some(name) if !layers.is_empty() => bad(&format!(
            "has no layer {name:?}; its layers are {}",
            names.join(", ")
        )),
        _ => bad("has no layer of R, G, B or Y channels"),
    })
}

/// Where a channel's samples go.
#[derive(Clone, Copy, Debug)]
enum Target {
    /// Into the texel components whose bits are set (1 = red … 8 = alpha).
    Slots(u8),
    /// Into a float plane at the channel's own resolution, for the
    /// reconstruction after all chunks are read.
    Plane(usize),
}

/// A plane a channel decodes into before it is resampled or converted.
struct PlaneSpec {
    channel: usize,
    /// Samples across and down.
    width: usize,
    height: usize,
}

/// A chunk's rectangle in pixel coordinates.
#[derive(Clone, Copy, Debug)]
struct Block {
    x0: i64,
    y0: i64,
    width: i64,
    height: i64,
}

/// One channel's samples within a block, as the codecs see them.
#[derive(Clone, Copy, Debug)]
struct ChannelBlock<'a> {
    name: &'a str,
    sample: Sample,
    linear: bool,
    /// Samples across.
    width: usize,
    /// Sampled lines.
    height: usize,
    x_sampling: i64,
    y_sampling: i64,
}

impl ChannelBlock<'_> {
    /// Bytes of one sampled line.
    fn line_bytes(&self) -> usize {
        self.width * self.sample.size()
    }

    /// Bytes of all its samples.
    fn bytes(&self) -> usize {
        self.line_bytes() * self.height
    }
}

/// A block's lines as the uncompressed chunk lays them out: for each line,
/// each channel sampled on it, its samples across.
#[derive(Debug)]
struct Layout<'a> {
    /// The first line's y.
    y0: i64,
    /// Lines in the block.
    lines: i64,
    channels: Vec<ChannelBlock<'a>>,
    /// Bytes of the whole chunk uncompressed.
    bytes: usize,
}

impl Layout<'_> {
    /// Line by line, the channels each line holds: `(channel, its row)`.
    fn rows(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (self.y0..self.y0 + self.lines).flat_map(move |y| {
            self.channels
                .iter()
                .enumerate()
                .filter(move |(_, ch)| y.rem_euclid(ch.y_sampling) == 0)
                .map(move |(c, ch)| (c, sampled(self.y0, y - self.y0, ch.y_sampling) as usize))
        })
    }

    /// Planar data — each channel's rows in turn — interleaved into
    /// `out` line by line.
    fn interleave(&self, planar: &[u8], out: &mut [u8]) -> Result<(), AssetError> {
        let mut starts = Vec::with_capacity(self.channels.len());
        let mut at = 0;
        for ch in &self.channels {
            starts.push(at);
            at += ch.bytes();
        }
        if planar.len() < at || out.len() != self.bytes {
            return Err(bad("chunk decompressed to the wrong size"));
        }
        let mut o = 0;
        for (c, row) in self.rows() {
            let n = self.channels[c].line_bytes();
            let from = starts[c] + row * n;
            out[o..o + n].copy_from_slice(&planar[from..from + n]);
            o += n;
        }
        Ok(())
    }
}

/// Lines `y` with `y % sampling == 0` in `y0 .. y0 + n`.
fn sampled(y0: i64, n: i64, sampling: i64) -> i64 {
    (y0 + n - 1).div_euclid(sampling) - (y0 - 1).div_euclid(sampling)
}

/// The layout of `block`'s chunk.
fn layout<'a>(part: &'a Part, block: Block) -> Result<Layout<'a>, AssetError> {
    let mut bytes = 0usize;
    let mut channels = Vec::with_capacity(part.channels.len());
    for c in &part.channels {
        let width = (block.width / c.x_sampling) as usize;
        let height = sampled(block.y0, block.height, c.y_sampling) as usize;
        let ch = ChannelBlock {
            name: &c.name,
            sample: c.sample,
            linear: c.linear,
            width,
            height,
            x_sampling: c.x_sampling,
            y_sampling: c.y_sampling,
        };
        bytes = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(c.sample.size()))
            .and_then(|n| n.checked_add(bytes))
            .filter(|&n| n <= MAX_CHUNK_BYTES)
            .ok_or_else(|| bad("has a chunk too large to decode"))?;
        channels.push(ch);
    }
    Ok(Layout {
        y0: block.y0,
        lines: block.height,
        channels,
        bytes,
    })
}

/// A chunk found through the offset table, its header checked.
struct Chunk<'a> {
    block: Block,
    packed: &'a [u8],
}

/// The part's full-resolution chunks, each where the offset table says,
/// its header naming the block the table's order gives it.
fn chunks<'a>(bytes: &'a [u8], file: &File, index: usize) -> Result<Vec<Chunk<'a>>, AssetError> {
    let part = &file.parts[index];
    let count = part.level_zero_chunks()?;
    let table = usize::try_from(count)
        .ok()
        .and_then(|n| n.checked_mul(8))
        .and_then(|n| part.table.checked_add(n))
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| bad("has an offset table past its end"))?;
    let offsets = &bytes[part.table..table];
    let dw = part.data_window;
    let (width, height) = (dw.width(), dw.height());
    let mut list = Vec::with_capacity(count as usize);
    let i32_at = |at: usize| -> Option<i64> {
        Some(i64::from(i32::from_le_bytes(
            bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
        )))
    };
    for (i, offset) in offsets.as_chunks::<8>().0.iter().enumerate() {
        let i = i as i64;
        let block = match part.tiles {
            Some(t) => {
                let across = header::ceil_div(width, t.width);
                let (tx, ty) = (i % across, i / across);
                Block {
                    x0: dw.min_x + tx * t.width,
                    y0: dw.min_y + ty * t.height,
                    width: t.width.min(width - tx * t.width),
                    height: t.height.min(height - ty * t.height),
                }
            }
            None => {
                let lines = part.compression()?.lines();
                Block {
                    x0: dw.min_x,
                    y0: dw.min_y + i * lines,
                    width,
                    height: lines.min(height - i * lines),
                }
            }
        };
        let broken = || {
            bad(&format!(
                "chunk {i} lies outside the file or is not the one its offset names"
            ))
        };
        let mut at = usize::try_from(u64::from_le_bytes(*offset)).map_err(|_| broken())?;
        if file.multipart {
            if i32_at(at) != Some(index as i64) {
                return Err(broken());
            }
            at += 4;
        }
        let expect: &[i64] = match part.tiles {
            Some(t) => &[
                (block.x0 - dw.min_x) / t.width,
                (block.y0 - dw.min_y) / t.height,
                0,
                0,
            ],
            None => &[block.y0],
        };
        for &want in expect {
            if i32_at(at) != Some(want) {
                return Err(broken());
            }
            at += 4;
        }
        let size = i32_at(at)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(broken)?;
        at += 4;
        let packed = at
            .checked_add(size)
            .and_then(|end| bytes.get(at..end))
            .ok_or_else(broken)?;
        list.push(Chunk { block, packed });
    }
    Ok(list)
}

/// A worker's buffers, kept from chunk to chunk.
#[derive(Default)]
struct Scratch {
    /// The chunk decompressed, laid out line by line.
    out: Vec<u8>,
    /// A codec's intermediate bytes.
    work: Vec<u8>,
    words: Vec<u16>,
    inflater: Option<Box<DecompressorOxide>>,
    huffman: huffman::Tables,
}

impl Scratch {
    /// `buffer` resized to `n` bytes, its contents unspecified.
    fn sized(buffer: &mut Vec<u8>, n: usize) -> &mut [u8] {
        buffer.clear();
        buffer.resize(n, 0);
        buffer
    }
}

/// Decompresses one chunk to its line-by-line layout: the packed bytes
/// themselves when they are stored uncompressed.
fn decompress<'a>(
    compression: Compression,
    packed: &'a [u8],
    layout: &Layout<'_>,
    scratch: &'a mut Scratch,
) -> Result<&'a [u8], AssetError> {
    let expected = layout.bytes;
    // A chunk that would not shrink is stored as it is, whatever the
    // compression.
    if packed.len() == expected {
        return Ok(packed);
    }
    let mut out = std::mem::take(&mut scratch.out);
    Scratch::sized(&mut out, expected);
    let done = match compression {
        Compression::None => Err(bad("has an uncompressed chunk of the wrong size")),
        Compression::Rle => rle::decode(packed, &mut out, scratch),
        Compression::Zips | Compression::Zip => zip::decode(packed, &mut out, scratch),
        Compression::Piz => piz::decode(packed, layout, &mut out, scratch),
        Compression::Pxr24 => pxr24::decode(packed, layout, &mut out, scratch),
        Compression::B44 | Compression::B44a => b44::decode(packed, layout, &mut out, scratch),
        Compression::Dwaa | Compression::Dwab => dwa::decode(packed, layout, &mut out, scratch),
    };
    scratch.out = out;
    done?;
    Ok(&scratch.out)
}

/// What a worker writes: rows of texels from `y0`, and the matching rows
/// of each plane.
struct Band<'a, T> {
    y0: i64,
    texels: &'a mut [[T; 4]],
    planes: Vec<PlaneRows<'a>>,
}

/// Rows of a plane from `row0`.
struct PlaneRows<'a> {
    row0: usize,
    width: usize,
    data: &'a mut [f32],
}

/// The part's geometry the unpacking needs.
struct Frame<'a> {
    part: &'a Part,
    compression: Compression,
    targets: Vec<Option<Target>>,
    width: usize,
}

/// Decodes `chunks` into `band`.
fn decode_band<T: Texel>(
    frame: &Frame<'_>,
    chunks: &[Chunk<'_>],
    band: &mut Band<'_, T>,
) -> Result<(), AssetError> {
    let mut scratch = Scratch::default();
    for chunk in chunks {
        let layout = layout(frame.part, chunk.block)?;
        let raw = decompress(frame.compression, chunk.packed, &layout, &mut scratch)?;
        unpack(frame, chunk.block, &layout, raw, band)?;
    }
    Ok(())
}

/// Writes a chunk's line-by-line samples to their targets.
fn unpack<T: Texel>(
    frame: &Frame<'_>,
    block: Block,
    layout: &Layout<'_>,
    raw: &[u8],
    band: &mut Band<'_, T>,
) -> Result<(), AssetError> {
    let dw = frame.part.data_window;
    let mut at = 0;
    let x = (block.x0 - dw.min_x) as usize;
    for y in block.y0..block.y0 + block.height {
        for (c, ch) in layout.channels.iter().enumerate() {
            if y.rem_euclid(ch.y_sampling) != 0 {
                continue;
            }
            let n = ch.line_bytes();
            let line = raw
                .get(at..at + n)
                .ok_or_else(|| bad("chunk decompressed to the wrong size"))?;
            at += n;
            match frame.targets[c] {
                None => {}
                Some(Target::Slots(mask)) => {
                    let row = (y - band.y0) as usize * frame.width + x;
                    put(&mut band.texels[row..row + ch.width], line, ch.sample, mask);
                }
                Some(Target::Plane(p)) => {
                    let plane = &mut band.planes[p];
                    let ys = frame.part.channels[c].y_sampling;
                    let xs = frame.part.channels[c].x_sampling;
                    let row = ((y - dw.min_y) / ys) as usize - plane.row0;
                    let col = x / xs as usize;
                    let start = row * plane.width + col;
                    put_plane(&mut plane.data[start..start + ch.width], line, ch.sample);
                }
            }
        }
    }
    if at != raw.len() {
        return Err(bad("chunk decompressed to the wrong size"));
    }
    Ok(())
}

/// Samples of `sample` type from `line` into the `mask` components of
/// `texels`.
#[inline]
fn put<T: Texel>(texels: &mut [[T; 4]], line: &[u8], sample: Sample, mask: u8) {
    #[inline(always)]
    fn each<T: Texel, const N: usize>(
        texels: &mut [[T; 4]],
        line: &[u8],
        mask: u8,
        value: impl Fn([u8; N]) -> T,
    ) {
        let samples = line.as_chunks::<N>().0;
        if mask.is_power_of_two() {
            let k = mask.trailing_zeros() as usize;
            for (t, s) in texels.iter_mut().zip(samples) {
                t[k] = value(*s);
            }
        } else {
            for (t, s) in texels.iter_mut().zip(samples) {
                let v = value(*s);
                for (k, c) in t.iter_mut().enumerate() {
                    if mask & (1 << k) != 0 {
                        *c = v;
                    }
                }
            }
        }
    }
    match sample {
        Sample::Half => each(texels, line, mask, |s| T::half(u16::from_le_bytes(s))),
        Sample::Float => each(texels, line, mask, |s| T::float(f32::from_le_bytes(s))),
        Sample::Uint => each(texels, line, mask, |s| {
            T::float(u32::from_le_bytes(s) as f32)
        }),
    }
}

/// Samples from `line` into a float plane's row.
#[inline]
fn put_plane(row: &mut [f32], line: &[u8], sample: Sample) {
    match sample {
        Sample::Half => {
            for (v, s) in row.iter_mut().zip(line.as_chunks::<2>().0) {
                *v = f16_to_f32(u16::from_le_bytes(*s));
            }
        }
        Sample::Float => {
            for (v, s) in row.iter_mut().zip(line.as_chunks::<4>().0) {
                *v = f32::from_le_bytes(*s);
            }
        }
        Sample::Uint => {
            for (v, s) in row.iter_mut().zip(line.as_chunks::<4>().0) {
                *v = u32::from_le_bytes(*s) as f32;
            }
        }
    }
}

/// Where each channel of the layer goes, and the planes that need.
struct Plan<'a> {
    part: &'a Part,
    width: usize,
    height: usize,
    targets: Vec<Option<Target>>,
    specs: Vec<PlaneSpec>,
}

impl Plan<'_> {
    /// Channel `c` into a plane of its own resolution.
    fn plane(&mut self, c: usize) {
        let ch: &Channel = &self.part.channels[c];
        self.targets[c] = Some(Target::Plane(self.specs.len()));
        self.specs.push(PlaneSpec {
            channel: c,
            width: self.width / ch.x_sampling as usize,
            height: self.height / ch.y_sampling as usize,
        });
    }

    /// Channel `c` into the `mask` components, through a plane when it is
    /// subsampled.
    fn direct_or_plane(&mut self, c: usize, mask: u8) {
        let ch = &self.part.channels[c];
        if ch.x_sampling == 1 && ch.y_sampling == 1 {
            self.targets[c] = Some(Target::Slots(mask));
        } else {
            self.plane(c);
        }
    }
}

/// The decoded planes.
struct Planes<'a> {
    part: &'a Part,
    specs: &'a [PlaneSpec],
    data: Vec<Vec<f32>>,
    width: usize,
    height: usize,
}

impl Planes<'_> {
    fn of(&self, c: usize) -> Option<usize> {
        self.specs.iter().position(|s| s.channel == c)
    }

    fn sampling(&self, c: usize) -> (usize, usize) {
        let ch = &self.part.channels[c];
        (ch.x_sampling as usize, ch.y_sampling as usize)
    }

    /// Channel `c`'s plane at full resolution, interpolated if subsampled.
    fn full(&self, c: usize) -> Option<Vec<f32>> {
        let p = self.of(c)?;
        let (xs, ys) = self.sampling(c);
        if (xs, ys) == (1, 1) {
            return Some(self.data[p].clone());
        }
        let spec = &self.specs[p];
        Some(yca::upsample(
            &self.data[p],
            spec.width,
            spec.height,
            xs,
            ys,
            self.width,
            self.height,
        ))
    }

    fn chroma(&self, c: usize) -> Option<yca::Chroma<'_>> {
        let p = self.of(c)?;
        Some(yca::Chroma {
            data: &self.data[p],
            width: self.specs[p].width,
            height: self.specs[p].height,
            sampling: self.sampling(c),
        })
    }

    /// Channel `c`, if it went to a plane, into the `mask` components.
    fn spread<T: Texel>(&self, c: usize, mask: u8, texels: &mut [[T; 4]]) {
        let Some(full) = self.of(c).and_then(|_| self.full(c)) else {
            return;
        };
        for (t, &v) in texels.iter_mut().zip(&full) {
            for (k, slot) in t.iter_mut().enumerate() {
                if mask & (1 << k) != 0 {
                    *slot = T::float(v);
                }
            }
        }
    }
}

/// Pixels below which one thread decodes: splitting costs more than it
/// gains.
const PARALLEL_PIXELS: usize = 1 << 18;

/// Decodes the chosen layer to texels of `T`.
fn decode_as<T: Texel>(
    bytes: &[u8],
    wanted: Option<&str>,
) -> Result<(u32, u32, Vec<[T; 4]>), AssetError> {
    let file = header::read(bytes)?;
    let layer = choose(&file, wanted)?;
    let part = &file.parts[layer.part];
    let compression = part.compression()?;
    let dw = part.data_window;
    let (w, h) = check_size(
        usize::try_from(dw.width()).unwrap_or(usize::MAX),
        usize::try_from(dw.height()).unwrap_or(usize::MAX),
    )?;
    let (width, height) = (w as usize, h as usize);
    let chunks = chunks(bytes, &file, layer.part)?;

    // Each channel the layer reads goes to texel components directly, or to
    // a plane when it must be resampled or converted first.
    let mut plan = Plan {
        part,
        width,
        height,
        targets: vec![None; part.channels.len()],
        specs: Vec::new(),
    };
    match layer.colors {
        Colors::Rgb(rgb) => {
            for (k, c) in rgb.into_iter().enumerate() {
                if let Some(c) = c {
                    plan.direct_or_plane(c, 1 << k);
                }
            }
        }
        Colors::Gray(y) => plan.direct_or_plane(y, 0b0111),
        Colors::Yca(yca) => {
            for c in yca {
                plan.plane(c);
            }
        }
    }
    if let Some(a) = layer.alpha {
        plan.direct_or_plane(a, 0b1000);
    }
    let Plan { targets, specs, .. } = plan;

    let mut texels = vec![[T::ZERO, T::ZERO, T::ZERO, T::ONE]; width * height];
    let mut planes: Vec<Vec<f32>> = specs
        .iter()
        .map(|s| vec![0.0; s.width * s.height])
        .collect();

    // Bands of whole chunks — a scanline chunk, or a row of tiles — split
    // into contiguous runs of rows, one per thread.
    let (band_lines, band_chunks) = match part.tiles {
        Some(t) => (t.height as usize, width.div_ceil(t.width as usize)),
        None => (compression.lines() as usize, 1),
    };
    let bands = chunks.len() / band_chunks;
    let threads = if width * height >= PARALLEL_PIXELS && bands > 1 {
        let chunk_bytes = layout(part, chunks[0].block)?.bytes.max(1);
        std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .min(bands)
            .min(16)
            .min((MAX_CHUNK_BYTES * 2 / chunk_bytes).max(1))
    } else {
        1
    };
    let frame = Frame {
        part,
        compression,
        targets,
        width,
    };

    // Each thread's band: its chunks, its rows of texels and of each plane.
    let mut work = Vec::with_capacity(threads);
    {
        let mut rest_texels: &mut [[T; 4]] = &mut texels;
        let mut rest_planes: Vec<&mut [f32]> =
            planes.iter_mut().map(|p| p.as_mut_slice()).collect();
        let mut row = 0usize;
        for t in 0..threads {
            let (b0, b1) = (bands * t / threads, bands * (t + 1) / threads);
            let end_row = (b1 * band_lines).min(height);
            let (mine, rest) =
                std::mem::take(&mut rest_texels).split_at_mut((end_row - row) * width);
            rest_texels = rest;
            let mut band_planes = Vec::with_capacity(specs.len());
            for (spec, data) in specs.iter().zip(rest_planes.iter_mut()) {
                let ys = part.channels[spec.channel].y_sampling as usize;
                let (from, to) = (row.div_ceil(ys), end_row.div_ceil(ys));
                let (mine, rest) = std::mem::take(data).split_at_mut((to - from) * spec.width);
                *data = rest;
                band_planes.push(PlaneRows {
                    row0: from,
                    width: spec.width,
                    data: mine,
                });
            }
            work.push((
                &chunks[b0 * band_chunks..b1 * band_chunks],
                Band {
                    y0: dw.min_y + row as i64,
                    texels: mine,
                    planes: band_planes,
                },
            ));
            row = end_row;
        }
    }
    if threads == 1 {
        for (chunks, band) in &mut work {
            decode_band(&frame, chunks, band)?;
        }
    } else {
        let frame = &frame;
        std::thread::scope(|scope| {
            let handles: Vec<_> = work
                .iter_mut()
                .map(|(chunks, band)| scope.spawn(move || decode_band(frame, chunks, band)))
                .collect();
            handles.into_iter().try_for_each(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(bad("decoder thread failed")))
            })
        })?;
    }
    drop(work);

    // Planes resampled or converted into the texels.
    let planes = Planes {
        part,
        specs: &specs,
        data: planes,
        width,
        height,
    };
    match layer.colors {
        Colors::Rgb(rgb) => {
            for (k, c) in rgb.into_iter().enumerate() {
                if let Some(c) = c {
                    planes.spread(c, 1 << k, &mut texels);
                }
            }
        }
        Colors::Gray(y) => planes.spread(y, 0b0111, &mut texels),
        Colors::Yca([y, ry, by]) => {
            let luma = planes
                .full(y)
                .ok_or_else(|| bad("lost its luminance plane"))?;
            let (Some(cr), Some(cb)) = (planes.chroma(ry), planes.chroma(by)) else {
                return Err(bad("lost a chroma plane"));
            };
            let rgb = yca::to_rgb(&luma, width, height, cr, cb, part.chromaticities);
            for (t, [r, g, b]) in texels.iter_mut().zip(rgb) {
                t[0] = T::float(r);
                t[1] = T::float(g);
                t[2] = T::float(b);
            }
        }
    }
    if let Some(a) = layer.alpha {
        planes.spread(a, 0b1000, &mut texels);
    }
    Ok((w, h, texels))
}

#[cfg(test)]
mod tests;
