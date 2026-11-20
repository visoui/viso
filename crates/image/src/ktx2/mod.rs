//! KTX2 textures: the Khronos container a texture travels in, its levels
//! largest first, each stored as is, Zstandard- or zlib-compressed. A file
//! holds texels of a format a GPU samples — RGBA8, BC1/3/4/5/7, ETC2, ASTC,
//! half or full floats — or Basis Universal UASTC blocks, which turn at load
//! into the format the device samples ([`crate::codec::uastc`]).
//!
//! [`Ktx2::parse`] reads and checks the header, the level index and the data
//! format descriptor; [`Ktx2::level`] gives a level's bytes, decompressed;
//! [`decode_ktx2`] gives the base level as an image a device with
//! [`SampledFormats`] samples — UASTC as ASTC 4×4, else BC7, else ETC2,
//! where whole blocks cover it, a format it does not sample decoded to RGBA8.
//! The image follows the texture convention: premultiplied, the channels as
//! stored. A level whose alpha the descriptor does not mark premultiplied
//! and that is not opaque is decoded and premultiplied, so it is RGBA8.
//!
//! Input is untrusted: every offset and length is checked against the file,
//! a level's size against the one its format and dimensions give, and the
//! dimensions against [`MAX_DIMENSION`](crate::MAX_DIMENSION) and
//! [`MAX_PIXELS`](crate::MAX_PIXELS), all before anything is allocated or
//! decompressed. Errors are values; nothing here panics on input.
//!
//! Array layers, cube faces and 3D depth are read as their first image; a
//! file's orientation key is not applied (rows are top first, as the format
//! defaults to). ETC1S files (BasisLZ) are refused.

#[cfg(test)]
mod tests;

use std::borrow::Cow;

use viso_gpu_abi::{SampledFormats, TextureFormat, f16_to_f32};
use viso_schema::resource::AssetBytes;

use crate::codec::{self, uastc};
use crate::hdr::HdrImage;
use crate::raster::{AssetError, RasterImage, Texels, check_size, premultiply};

/// The first 12 bytes of a KTX2 file.
pub const IDENTIFIER: [u8; 12] = [
    0xab, 0x4b, 0x54, 0x58, 0x20, 0x32, 0x30, 0xbb, 0x0d, 0x0a, 0x1a, 0x0a,
];

/// Whether `bytes` open as a KTX2 file (by its identifier alone).
pub fn is_ktx2(bytes: &[u8]) -> bool {
    bytes.starts_with(&IDENTIFIER)
}

/// The header's size, which the level index follows.
const HEADER: usize = 80;

/// The most bytes a level may hold, every layer and face counted: a
/// largest raster's worth of float texels.
const MAX_LEVEL_BYTES: u64 = crate::raster::MAX_PIXELS * 16;

/// The descriptor's color model of UASTC and of ETC1S.
const MODEL_UASTC: u8 = 166;
const MODEL_ETC1S: u8 = 163;

/// What a file's texels are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ktx2Content {
    /// Texels of a format a texture holds as they are; an sRGB file names
    /// the format's linear twin, its [`Ktx2::srgb`] set.
    Texels(TextureFormat),
    /// BC4: one channel of data.
    Bc4,
    /// BC5: two channels of data, a normal map's X and Y.
    Bc5,
    /// Half-float RGBA, linear.
    Rgba16Float,
    /// Float RGBA, linear.
    Rgba32Float,
    /// UASTC blocks.
    Uastc,
}

impl Ktx2Content {
    /// The bytes a `width × height` image of it takes.
    fn size(self, width: u32, height: u32) -> Option<usize> {
        let blocks = (width as usize).div_ceil(4) * (height as usize).div_ceil(4);
        let texels = width as usize * height as usize;
        match self {
            Ktx2Content::Texels(format) => Some(format.data_size(width, height)),
            Ktx2Content::Bc4 => blocks.checked_mul(8),
            Ktx2Content::Bc5 | Ktx2Content::Uastc => blocks.checked_mul(16),
            Ktx2Content::Rgba16Float => texels.checked_mul(8),
            Ktx2Content::Rgba32Float => texels.checked_mul(16),
        }
    }
}

/// How a file's levels are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    None,
    Zstd,
    Zlib,
}

/// Where a level lies in the file, and its size decompressed.
#[derive(Debug, Clone, Copy)]
struct Level {
    offset: usize,
    length: usize,
    size: usize,
}

/// A KTX2 file read in place: its header, level index and descriptor
/// checked, its levels still where they lie.
#[derive(Debug, Clone)]
pub struct Ktx2<'a> {
    bytes: &'a [u8],
    width: u32,
    height: u32,
    content: Ktx2Content,
    srgb: bool,
    premultiplied: bool,
    alpha: bool,
    scheme: Scheme,
    /// The images a level holds: layers × faces × depth.
    images: usize,
    levels: Vec<Level>,
}

/// A refusal of the file, `why` it is malformed.
fn bad(why: &str) -> AssetError {
    AssetError::Decode(format!("the KTX2 file {why}"))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"))
}

/// The texel format of Vulkan format `vk`, with whether it is sRGB.
fn vk_format(vk: u32) -> Option<(Ktx2Content, bool)> {
    use TextureFormat as F;
    let texels = |f: TextureFormat, srgb: bool| Some((Ktx2Content::Texels(f), srgb));
    match vk {
        37 => texels(F::Rgba8Unorm, false),
        43 => texels(F::Rgba8Unorm, true),
        44 => texels(F::Bgra8Unorm, false),
        50 => texels(F::Bgra8Unorm, true),
        97 => Some((Ktx2Content::Rgba16Float, false)),
        109 => Some((Ktx2Content::Rgba32Float, false)),
        // BC1 with and without alpha: the punch-through texel decodes
        // transparent either way.
        131 | 133 => texels(F::Bc1RgbaUnorm, false),
        132 | 134 => texels(F::Bc1RgbaUnorm, true),
        137 => texels(F::Bc3RgbaUnorm, false),
        138 => texels(F::Bc3RgbaUnorm, true),
        139 => Some((Ktx2Content::Bc4, false)),
        141 => Some((Ktx2Content::Bc5, false)),
        145 => texels(F::Bc7RgbaUnorm, false),
        146 => texels(F::Bc7RgbaUnorm, true),
        147 => texels(F::Etc2Rgb8Unorm, false),
        148 => texels(F::Etc2Rgb8Unorm, true),
        149 => texels(F::Etc2Rgb8A1Unorm, false),
        150 => texels(F::Etc2Rgb8A1Unorm, true),
        151 => texels(F::Etc2Rgba8Unorm, false),
        152 => texels(F::Etc2Rgba8Unorm, true),
        157 => texels(F::Astc4x4Unorm, false),
        158 => texels(F::Astc4x4Unorm, true),
        165 => texels(F::Astc6x6Unorm, false),
        166 => texels(F::Astc6x6Unorm, true),
        171 => texels(F::Astc8x8Unorm, false),
        172 => texels(F::Astc8x8Unorm, true),
        _ => None,
    }
}

/// What the basic descriptor block of `dfd` says: its color model, whether
/// its transfer is sRGB, whether its alpha is premultiplied, and the channel
/// of each sample.
struct Descriptor {
    model: u8,
    srgb: bool,
    premultiplied: bool,
    channels: Vec<u8>,
}

fn descriptor(dfd: &[u8]) -> Result<Descriptor, AssetError> {
    if dfd.len() < 4 + 24 || u32_at(dfd, 0) as usize != dfd.len() {
        return Err(bad("has a malformed data format descriptor"));
    }
    let block = &dfd[4..];
    let size = usize::from(u16::from_le_bytes([block[6], block[7]]));
    if u32_at(block, 0) != 0 || size < 24 || size > block.len() || (size - 24) % 16 != 0 {
        return Err(bad("has no basic data format descriptor"));
    }
    let channels = block[24..size]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|sample| sample[3] & 0x0f)
        .collect();
    Ok(Descriptor {
        model: block[8],
        srgb: block[10] == 2,
        premultiplied: block[11] & 1 == 1,
        channels,
    })
}

impl<'a> Ktx2<'a> {
    /// `bytes` read as a KTX2 file.
    ///
    /// # Errors
    ///
    /// Bytes that are not a KTX2 file, one malformed, one past the raster
    /// limits, or one in a format or supercompression this crate does not
    /// read.
    pub fn parse(bytes: &'a [u8]) -> Result<Ktx2<'a>, AssetError> {
        if !is_ktx2(bytes) {
            return Err(AssetError::Format);
        }
        if bytes.len() < HEADER {
            return Err(bad("ends inside its header"));
        }
        let field = |i: usize| u32_at(bytes, 12 + 4 * i);
        let (vk, width, height, depth) = (field(0), field(2), field(3), field(4));
        let (layers, faces, level_count, scheme) = (field(5), field(6), field(7), field(8));
        let (dfd_at, dfd_len) = (field(9) as usize, field(10) as usize);
        let scheme = match scheme {
            0 => Scheme::None,
            2 => Scheme::Zstd,
            3 => Scheme::Zlib,
            1 => return Err(bad("is ETC1S (BasisLZ), which this build does not read")),
            _ => return Err(bad("names an unknown supercompression")),
        };
        let height = height.max(1);
        let (width, height) = check_size(width as usize, height as usize)?;
        if depth > 1 {
            return Err(bad("is a 3D texture"));
        }
        if faces != 1 && faces != 6 {
            return Err(bad("has a face count that is neither 1 nor 6"));
        }
        let images = (layers.max(1) as usize)
            .checked_mul(faces as usize)
            .filter(|&n| n <= 1 << 16)
            .ok_or_else(|| bad("has too many layers"))?;
        let most = 32 - width.max(height).leading_zeros();
        if level_count > most {
            return Err(bad("has more levels than its size halves to"));
        }
        let level_count = level_count.max(1) as usize;
        let index_end = HEADER + 24 * level_count;
        if bytes.len() < index_end {
            return Err(bad("ends inside its level index"));
        }
        let dfd = bytes
            .get(dfd_at..dfd_at.saturating_add(dfd_len))
            .filter(|_| dfd_at >= index_end)
            .ok_or_else(|| bad("has its data format descriptor outside the file"))?;
        let d = descriptor(dfd)?;
        let (content, srgb) = match vk {
            0 if d.model == MODEL_UASTC => (Ktx2Content::Uastc, d.srgb),
            0 if d.model == MODEL_ETC1S => {
                return Err(bad("is ETC1S (BasisLZ), which this build does not read"));
            }
            vk => {
                vk_format(vk).ok_or_else(|| bad("holds a texel format this build does not read"))?
            }
        };
        // UASTC names its RGBA and RRRG channels 3 and 5; any other format
        // names alpha 15.
        let alpha = match content {
            Ktx2Content::Uastc => d.channels.first().is_some_and(|&c| c == 3 || c == 5),
            Ktx2Content::Texels(f) => f != TextureFormat::Etc2Rgb8Unorm,
            _ => true,
        } || d.channels.contains(&15);
        let mut levels = Vec::with_capacity(level_count);
        for k in 0..level_count {
            let at = HEADER + 24 * k;
            let (offset, length, size) = (
                u64_at(bytes, at),
                u64_at(bytes, at + 8),
                u64_at(bytes, at + 16),
            );
            let (w, h) = level_size(width, height, k as u32);
            let expect = content
                .size(w, h)
                .and_then(|s| s.checked_mul(images))
                .filter(|&s| s as u64 <= MAX_LEVEL_BYTES)
                .ok_or_else(|| bad("has a level too large"))?;
            if size != expect as u64 || (scheme == Scheme::None && length != size) {
                return Err(bad("has a level of the wrong size"));
            }
            let end = offset
                .checked_add(length)
                .filter(|&e| e <= bytes.len() as u64);
            if offset < index_end as u64 || end.is_none() {
                return Err(bad("has a level outside the file"));
            }
            levels.push(Level {
                offset: offset as usize,
                length: length as usize,
                size: expect,
            });
        }
        Ok(Ktx2 {
            bytes,
            width,
            height,
            content,
            srgb,
            premultiplied: d.premultiplied,
            alpha,
            scheme,
            images,
            levels,
        })
    }

    /// The base level's size in texels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// What the texels are.
    pub fn content(&self) -> Ktx2Content {
        self.content
    }

    /// Whether the color channels are sRGB-encoded.
    pub fn srgb(&self) -> bool {
        self.srgb
    }

    /// Whether the descriptor marks the alpha premultiplied.
    pub fn premultiplied(&self) -> bool {
        self.premultiplied
    }

    /// Whether the texels may have alpha below one: the descriptor names an
    /// alpha channel, or the format carries one.
    pub fn alpha(&self) -> bool {
        self.alpha
    }

    /// How many levels the file holds, the base first.
    pub fn level_count(&self) -> usize {
        self.levels.len()
    }

    /// The first image of level `k`'s bytes, decompressed: borrowed from the
    /// file when stored as is.
    ///
    /// # Errors
    ///
    /// No level `k`, or one that does not decompress to its size.
    pub fn level(&self, k: usize) -> Result<Cow<'a, [u8]>, AssetError> {
        let level = self.levels.get(k).ok_or_else(|| bad("has no such level"))?;
        let stored = &self.bytes[level.offset..level.offset + level.length];
        let image = level.size / self.images;
        Ok(match self.scheme {
            Scheme::None => Cow::Borrowed(&stored[..image]),
            Scheme::Zstd => {
                let mut all = crate::zstd::decompress(stored, level.size).map_err(|e| {
                    AssetError::Decode(format!("a KTX2 level does not decompress: {e}"))
                })?;
                all.truncate(image);
                Cow::Owned(all)
            }
            Scheme::Zlib => {
                let mut all =
                    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(stored, level.size)
                        .ok()
                        .filter(|all| all.len() == level.size)
                        .ok_or_else(|| bad("has a level that does not inflate to its size"))?;
                all.truncate(image);
                Cow::Owned(all)
            }
        })
    }

    /// The byte range of level `k`'s first image in the file, when it is
    /// stored as is.
    fn stored_range(&self, k: usize) -> Option<(usize, usize)> {
        let level = self.levels.get(k)?;
        (self.scheme == Scheme::None)
            .then(|| (level.offset, level.offset + level.size / self.images))
    }

    /// The format level `k` takes on a device that samples `sampled`: the
    /// file's own when the device samples it (BC4 and BC5 included), UASTC
    /// as ASTC 4×4, BC7 or
    /// ETC2 in that order when whole blocks cover the level, else RGBA8.
    pub fn format_for(&self, k: usize, sampled: SampledFormats) -> TextureFormat {
        let (w, h) = level_size(self.width, self.height, k as u32);
        let whole = w % 4 == 0 && h % 4 == 0;
        match self.content {
            // BGRA8 is a surface's order; an image is RGBA8.
            Ktx2Content::Texels(f)
                if f != TextureFormat::Bgra8Unorm && sampled.contains(f.sampled_class()) =>
            {
                f
            }
            Ktx2Content::Bc4 if sampled.contains(SampledFormats::BC) => TextureFormat::Bc4RUnorm,
            Ktx2Content::Bc5 if sampled.contains(SampledFormats::BC) => TextureFormat::Bc5RgUnorm,
            Ktx2Content::Uastc if whole && sampled.contains(SampledFormats::ASTC) => {
                TextureFormat::Astc4x4Unorm
            }
            Ktx2Content::Uastc if whole && sampled.contains(SampledFormats::BC) => {
                TextureFormat::Bc7RgbaUnorm
            }
            Ktx2Content::Uastc if whole && sampled.contains(SampledFormats::ETC2) => {
                if self.alpha {
                    TextureFormat::Etc2Rgba8Unorm
                } else {
                    TextureFormat::Etc2Rgb8Unorm
                }
            }
            _ => TextureFormat::Rgba8Unorm,
        }
    }

    /// Level `k` as `format`, which [`format_for`](Self::format_for) names
    /// for some device: the file's own texels, UASTC transcoded, or RGBA8
    /// decoded from either — floats tone-clamped and sRGB-encoded, BC4 and
    /// BC5 channels as red and green over opaque black. Channels as stored:
    /// nothing is premultiplied here.
    ///
    /// # Errors
    ///
    /// A level that does not decompress, or a format the level does not
    /// turn into.
    pub fn transcode(&self, k: usize, format: TextureFormat) -> Result<Vec<u8>, AssetError> {
        let (w, h) = level_size(self.width, self.height, k as u32);
        let data = self.level(k)?;
        let refused = || bad("level does not turn into that format");
        match self.content {
            Ktx2Content::Texels(f) if f == format => Ok(data.into_owned()),
            Ktx2Content::Bc4 if format == TextureFormat::Bc4RUnorm => Ok(data.into_owned()),
            Ktx2Content::Bc5 if format == TextureFormat::Bc5RgUnorm => Ok(data.into_owned()),
            Ktx2Content::Uastc => uastc::transcode_uastc(format, w, h, &data).ok_or_else(refused),
            _ if format != TextureFormat::Rgba8Unorm => Err(refused()),
            Ktx2Content::Texels(f) => codec::decode(f, w, h, &data)
                .map(|t| t.into_flattened())
                .ok_or_else(refused),
            Ktx2Content::Bc4 => Ok(codec::bc::decode_bc4_image(w, h, &data)
                .ok_or_else(refused)?
                .into_iter()
                .flat_map(|r| [r, 0, 0, 255])
                .collect()),
            Ktx2Content::Bc5 => Ok(codec::bc::decode_bc5_image(w, h, &data)
                .ok_or_else(refused)?
                .into_iter()
                .flat_map(|[r, g]| [r, g, 0, 255])
                .collect()),
            Ktx2Content::Rgba16Float | Ktx2Content::Rgba32Float => {
                let texels = if self.content == Ktx2Content::Rgba16Float {
                    data.as_chunks::<8>()
                        .0
                        .iter()
                        .map(|t| {
                            std::array::from_fn(|c| {
                                f16_to_f32(u16::from_le_bytes([t[2 * c], t[2 * c + 1]]))
                            })
                        })
                        .collect()
                } else {
                    data.as_chunks::<16>()
                        .0
                        .iter()
                        .map(|t| {
                            std::array::from_fn(|c| {
                                f32::from_le_bytes(t[4 * c..4 * c + 4].try_into().expect("4 bytes"))
                            })
                        })
                        .collect()
                };
                let image = HdrImage {
                    width: w,
                    height: h,
                    texels,
                };
                Ok(image.to_raster().texels.to_vec())
            }
        }
    }
}

/// The size of level `k` of a `width × height` texture.
pub fn level_size(width: u32, height: u32, k: u32) -> (u32, u32) {
    ((width >> k).max(1), (height >> k).max(1))
}

/// The base level of the KTX2 file `bytes` as an image a device that
/// samples `sampled` takes ([`Ktx2::format_for`]), following the texture
/// convention: premultiplied, channels as stored. Texels stored as is in a
/// format the device samples are borrowed from `bytes`.
///
/// # Errors
///
/// As [`Ktx2::parse`] and [`Ktx2::transcode`].
pub fn decode_ktx2(bytes: &AssetBytes, sampled: SampledFormats) -> Result<RasterImage, AssetError> {
    let file = Ktx2::parse(bytes)?;
    let (width, height) = file.size();
    let format = file.format_for(0, sampled);
    let straight = file.alpha && !file.premultiplied;
    if straight && format != TextureFormat::Rgba8Unorm {
        // Straight alpha keeps the file's format only on an opaque level,
        // which its decoded texels tell.
        let mut texels = file.transcode(0, TextureFormat::Rgba8Unorm)?;
        if texels.as_chunks::<4>().0.iter().any(|t| t[3] != 255) {
            premultiply_all(&mut texels);
            return Ok(RasterImage::rgba8(width, height, texels));
        }
    }
    let premultiplies = straight && format == TextureFormat::Rgba8Unorm;
    let raster = |texels: Texels| RasterImage {
        width,
        height,
        natural: [width as f32, height as f32],
        format,
        texels,
    };
    if !premultiplies
        && file.content == Ktx2Content::Texels(format)
        && let Some((start, end)) = file.stored_range(0)
    {
        return Ok(raster(Texels::slice(bytes.clone(), start, end)));
    }
    let mut texels = file.transcode(0, format)?;
    if premultiplies {
        premultiply_all(&mut texels);
    }
    Ok(raster(Texels::owned(texels)))
}

/// Straight-alpha RGBA8 `texels` premultiplied in place.
fn premultiply_all(texels: &mut [u8]) {
    for t in texels.as_chunks_mut::<4>().0 {
        *t = premultiply(*t);
    }
}
