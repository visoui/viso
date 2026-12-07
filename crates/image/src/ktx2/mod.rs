//! KTX2 textures: the Khronos container a texture travels in, its levels
//! largest first, each stored as is, Zstandard- or zlib-compressed. A file
//! holds texels of a format a GPU samples — RGBA8, BC1/3/4/5/7, ETC2, ASTC,
//! half or full floats — or Basis Universal UASTC blocks, which turn at load
//! into the format the device samples ([`crate::codec::uastc`]), or Basis
//! Universal ETC1S (BasisLZ): codebooks in the file's global data and each
//! image Huffman-coded against them, decoded at load into ETC1 blocks.
//!
//! [`Ktx2::parse`] reads and checks the header, the level index, the data
//! format descriptor and an ETC1S file's codebooks; [`Ktx2::level`] gives a
//! level's bytes, decompressed (ETC1S as its ETC1 blocks); [`decode_ktx2`]
//! gives the base level as an image a device with [`SampledFormats`]
//! samples — UASTC as ASTC 4×4, else BC7, else ETC2, ETC1S without alpha as
//! ETC2 RGB, where whole blocks cover it, a format it does not sample (and
//! ETC1S with alpha) decoded to RGBA8.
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
//! A level holds every image of the texture at its size: each array layer's
//! cube faces (`+x`, `-x`, `+y`, `-y`, `+z`, `-z`), each face's depth slices
//! (a 3D texture's depth halving down the levels as its sides do), in that
//! order. [`Ktx2::image`] gives one of them, [`decode_ktx2_images`] every
//! base image; [`Ktx2::level`] and [`decode_ktx2`] the first. A file's
//! orientation key is not applied (rows are top first, as the format
//! defaults to). ETC1S video (images coded against the one before) is
//! refused.

#[cfg(test)]
mod tests;

use std::borrow::Cow;

use viso_gpu_abi::{SampledFormats, TextureFormat, f16_to_f32};
use viso_schema::resource::AssetBytes;

use crate::codec::etc1s::{Codebooks, etc1s_to_rgba};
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
    /// ETC1S: each image decodes to ETC1 blocks, and, where the file has
    /// alpha, a second set whose green is the alpha.
    Etc1s,
}

impl Ktx2Content {
    /// The bytes a `width × height` image of it takes.
    fn size(self, width: u32, height: u32) -> Option<usize> {
        let blocks = (width as usize).div_ceil(4) * (height as usize).div_ceil(4);
        let texels = width as usize * height as usize;
        match self {
            Ktx2Content::Texels(format) => Some(format.data_size(width, height)),
            Ktx2Content::Bc4 | Ktx2Content::Etc1s => blocks.checked_mul(8),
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
    BasisLz,
    Zstd,
    Zlib,
}

/// Where a level lies in the file, and its size decompressed (an ETC1S
/// level's: its ETC1 blocks).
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
    /// Its array layers (one where it is not an array), cube faces (one or
    /// six) and base depth (one where it is not 3D).
    layers: u32,
    faces: u32,
    depth: u32,
    levels: Vec<Level>,
    /// An ETC1S file's codebooks and where each image lies.
    etc1s: Option<Etc1s>,
}

/// An ETC1S file's global data: its codebooks, and each image's coded color
/// and alpha in the file, every level's images in turn.
#[derive(Debug, Clone)]
struct Etc1s {
    codebooks: Codebooks,
    images: Vec<Etc1sImage>,
}

/// Where an ETC1S image's coded color and alpha lie in the file.
#[derive(Debug, Clone, Copy)]
struct Etc1sImage {
    color: (usize, usize),
    alpha: Option<(usize, usize)>,
}

/// The sizes of an ETC1S global data header and of an image's entry.
const ETC1S_HEADER: u64 = 20;
const ETC1S_IMAGE: u64 = 20;

/// An ETC1S image's flag marking it coded against the image before.
const ETC1S_P_FRAME: u32 = 2;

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
            1 => Scheme::BasisLz,
            2 => Scheme::Zstd,
            3 => Scheme::Zlib,
            _ => return Err(bad("names an unknown supercompression")),
        };
        let height = height.max(1);
        let (width, height) = check_size(width as usize, height as usize)?;
        let (layers, depth) = (layers.max(1), depth.max(1));
        if faces != 1 && faces != 6 {
            return Err(bad("has a face count that is neither 1 nor 6"));
        }
        if faces == 6 && (width != height || depth > 1) {
            return Err(bad("has cube faces that are not square or are 3D"));
        }
        if depth > crate::MAX_DIMENSION {
            return Err(bad("is deeper than an image is wide"));
        }
        (layers as usize)
            .checked_mul(faces as usize)
            .and_then(|n| n.checked_mul(depth as usize))
            .filter(|&n| n <= 1 << 16)
            .ok_or_else(|| bad("has too many layers"))?;
        let most = 32 - width.max(height).max(depth).leading_zeros();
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
            0 if d.model == MODEL_ETC1S => (Ktx2Content::Etc1s, d.srgb),
            vk => {
                vk_format(vk).ok_or_else(|| bad("holds a texel format this build does not read"))?
            }
        };
        if (content == Ktx2Content::Etc1s) != (scheme == Scheme::BasisLz) {
            return Err(bad("pairs ETC1S and BasisLZ with something else"));
        }
        // UASTC names its RGBA and RRRG channels 3 and 5; ETC1S has a second
        // sample, its alpha images; any other format names alpha 15.
        let alpha = match content {
            Ktx2Content::Uastc => d.channels.first().is_some_and(|&c| c == 3 || c == 5),
            Ktx2Content::Etc1s => d.channels.len() > 1,
            Ktx2Content::Texels(f) => f != TextureFormat::Etc2Rgb8Unorm,
            _ => true,
        } || d.channels.contains(&15);
        let slices = if content == Ktx2Content::Etc1s && alpha {
            2
        } else {
            1
        };
        let mut levels = Vec::with_capacity(level_count);
        for k in 0..level_count {
            let at = HEADER + 24 * k;
            let (offset, length, size) = (
                u64_at(bytes, at),
                u64_at(bytes, at + 8),
                u64_at(bytes, at + 16),
            );
            let (w, h) = level_size(width, height, k as u32);
            let images = images_at(layers, faces, depth, k);
            let expect = content
                .size(w, h)
                .and_then(|s| s.checked_mul(images * slices))
                .filter(|&s| s as u64 <= MAX_LEVEL_BYTES)
                .ok_or_else(|| bad("has a level too large"))?;
            // A BasisLZ level records no size of its own.
            let recorded = if scheme == Scheme::BasisLz {
                0
            } else {
                expect as u64
            };
            if size != recorded
                || (scheme == Scheme::None && length != size)
                || (scheme == Scheme::BasisLz && length == 0)
            {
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
        let etc1s = if scheme == Scheme::BasisLz {
            let images: Vec<usize> = (0..levels.len())
                .map(|k| images_at(layers, faces, depth, k))
                .collect();
            Some(etc1s_global(bytes, index_end, &levels, &images, alpha)?)
        } else {
            None
        };
        Ok(Ktx2 {
            bytes,
            width,
            height,
            content,
            srgb,
            premultiplied: d.premultiplied,
            alpha,
            scheme,
            layers,
            faces,
            depth,
            levels,
            etc1s,
        })
    }

    /// Its array layers: one where it is not an array.
    pub fn layers(&self) -> u32 {
        self.layers
    }

    /// Its cube faces: six for a cube map, else one.
    pub fn faces(&self) -> u32 {
        self.faces
    }

    /// Its base level's depth in texels: one where it is not 3D.
    pub fn depth(&self) -> u32 {
        self.depth
    }

    /// How many images level `k` holds: layers × faces × its depth.
    pub fn images(&self, k: usize) -> usize {
        images_at(self.layers, self.faces, self.depth, k)
    }

    /// Which of level `k`'s images is `layer`'s `face`'s depth slice
    /// `slice`, the order they lie in.
    pub fn image_index(&self, k: usize, layer: u32, face: u32, slice: u32) -> usize {
        let slices = (self.depth >> k).max(1) as usize;
        (layer as usize * self.faces as usize + face as usize) * slices + slice as usize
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
    /// alpha channel (ETC1S: a second sample, its alpha images), or the
    /// format carries one.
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
        self.image(k, 0)
    }

    /// Image `index` of level `k`'s bytes ([`image_index`](Self::image_index)),
    /// decompressed: borrowed from the file when stored as is. An ETC1S
    /// image decodes to its ETC1 blocks, then, where the file has alpha, its
    /// alpha's.
    ///
    /// # Errors
    ///
    /// No level `k` or image `index` in it, or a level that does not
    /// decompress to its size or an ETC1S image that does not decode.
    pub fn image(&self, k: usize, index: usize) -> Result<Cow<'a, [u8]>, AssetError> {
        let level = self.levels.get(k).ok_or_else(|| bad("has no such level"))?;
        let images = self.images(k);
        if index >= images {
            return Err(bad("has no such image"));
        }
        let stored = &self.bytes[level.offset..level.offset + level.length];
        let image = level.size / images;
        let range = index * image..(index + 1) * image;
        Ok(match self.scheme {
            Scheme::None => Cow::Borrowed(&stored[range]),
            Scheme::BasisLz => Cow::Owned(self.etc1s_image(k, index, image)?),
            Scheme::Zstd => {
                let all = crate::zstd::decompress(stored, level.size).map_err(|e| {
                    AssetError::Decode(format!("a KTX2 level does not decompress: {e}"))
                })?;
                Cow::Owned(
                    all.get(range)
                        .ok_or_else(|| bad("has a short level"))?
                        .to_vec(),
                )
            }
            Scheme::Zlib => {
                let all =
                    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(stored, level.size)
                        .ok()
                        .filter(|all| all.len() == level.size)
                        .ok_or_else(|| bad("has a level that does not inflate to its size"))?;
                Cow::Owned(all[range].to_vec())
            }
        })
    }

    /// Image `index` of level `k` of an ETC1S file decoded to its ETC1
    /// blocks, `size` bytes: the color's, then the alpha's where it has
    /// alpha.
    fn etc1s_image(&self, k: usize, index: usize, size: usize) -> Result<Vec<u8>, AssetError> {
        let etc1s = self
            .etc1s
            .as_ref()
            .ok_or_else(|| bad("has no ETC1S data"))?;
        let first: usize = (0..k).map(|j| self.images(j)).sum();
        let image = etc1s
            .images
            .get(first + index)
            .ok_or_else(|| bad("has no such image"))?;
        let (w, h) = level_size(self.width, self.height, k as u32);
        let (bx, by) = (w.div_ceil(4) as usize, h.div_ceil(4) as usize);
        let mut out = vec![0u8; size];
        let (color, alpha) = out
            .split_at_mut_checked(bx * by * 8)
            .ok_or_else(|| bad("has a short level"))?;
        let undecodable = || bad("has an ETC1S image that does not decode");
        let (start, end) = image.color;
        etc1s
            .codebooks
            .decode(bx, by, &self.bytes[start..end], color)
            .ok_or_else(undecodable)?;
        if let Some((start, end)) = image.alpha {
            etc1s
                .codebooks
                .decode(bx, by, &self.bytes[start..end], alpha)
                .ok_or_else(undecodable)?;
        }
        Ok(out)
    }

    /// The byte range of image `index` of level `k` in the file, when it is
    /// stored as is.
    fn stored_range(&self, k: usize, index: usize) -> Option<(usize, usize)> {
        let level = self.levels.get(k)?;
        let image = level.size / self.images(k);
        (self.scheme == Scheme::None && index < self.images(k)).then(|| {
            let start = level.offset + index * image;
            (start, start + image)
        })
    }

    /// The format level `k` takes on a device that samples `sampled`: the
    /// file's own when the device samples it (BC4 and BC5 included), UASTC
    /// as ASTC 4×4, BC7 or ETC2 in that order and ETC1S without alpha as
    /// ETC2 RGB when whole blocks cover the level, else RGBA8.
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
            Ktx2Content::Etc1s
                if whole && !self.alpha && sampled.contains(SampledFormats::ETC2) =>
            {
                TextureFormat::Etc2Rgb8Unorm
            }
            _ => TextureFormat::Rgba8Unorm,
        }
    }

    /// Level `k` as `format`, which [`format_for`](Self::format_for) names
    /// for some device: the file's own texels, UASTC transcoded, ETC1S's
    /// color blocks as ETC2 RGB, or RGBA8 decoded from any — floats
    /// tone-clamped and sRGB-encoded, BC4 and BC5 channels as red and green
    /// over opaque black, ETC1S alpha from its alpha blocks' green. Channels
    /// as stored: nothing is premultiplied here.
    ///
    /// # Errors
    ///
    /// A level that does not decompress, or a format the level does not
    /// turn into.
    pub fn transcode(&self, k: usize, format: TextureFormat) -> Result<Vec<u8>, AssetError> {
        self.transcode_image(k, 0, format)
    }

    /// Image `index` of level `k` as `format`, as
    /// [`transcode`](Self::transcode) turns the first.
    ///
    /// # Errors
    ///
    /// As [`transcode`](Self::transcode), and no image `index`.
    pub fn transcode_image(
        &self,
        k: usize,
        index: usize,
        format: TextureFormat,
    ) -> Result<Vec<u8>, AssetError> {
        let (w, h) = level_size(self.width, self.height, k as u32);
        let data = self.image(k, index)?;
        let refused = || bad("level does not turn into that format");
        match self.content {
            Ktx2Content::Texels(f) if f == format => Ok(data.into_owned()),
            Ktx2Content::Bc4 if format == TextureFormat::Bc4RUnorm => Ok(data.into_owned()),
            Ktx2Content::Bc5 if format == TextureFormat::Bc5RgUnorm => Ok(data.into_owned()),
            Ktx2Content::Uastc => uastc::transcode_uastc(format, w, h, &data).ok_or_else(refused),
            Ktx2Content::Etc1s => {
                let blocks = w.div_ceil(4) as usize * h.div_ceil(4) as usize * 8;
                let (color, alpha) = data.split_at_checked(blocks).ok_or_else(refused)?;
                let alpha = (!alpha.is_empty()).then_some(alpha);
                match format {
                    TextureFormat::Etc2Rgb8Unorm => Ok(color.to_vec()),
                    TextureFormat::Rgba8Unorm => {
                        etc1s_to_rgba(w, h, color, alpha).ok_or_else(refused)
                    }
                    _ => Err(refused()),
                }
            }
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

impl Ktx2<'_> {
    /// Image `index` of level `k`'s texels, each channel as stored: half and
    /// full floats as they are, every other format decoded to RGBA8 and
    /// taken over 255 (still sRGB-encoded where [`srgb`](Self::srgb)), BC4
    /// and BC5 as red and green over opaque black. Rows from the top.
    ///
    /// # Errors
    ///
    /// As [`transcode_image`](Self::transcode_image).
    pub fn texels_f32(&self, k: usize, index: usize) -> Result<Vec<[f32; 4]>, AssetError> {
        let data = match self.content {
            Ktx2Content::Rgba16Float | Ktx2Content::Rgba32Float => self.image(k, index)?,
            _ => {
                let bytes = self.transcode_image(k, index, TextureFormat::Rgba8Unorm)?;
                return Ok(bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|t| t.map(|c| f32::from(c) / 255.0))
                    .collect());
            }
        };
        Ok(if self.content == Ktx2Content::Rgba16Float {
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
                        f32::from_le_bytes([t[4 * c], t[4 * c + 1], t[4 * c + 2], t[4 * c + 3]])
                    })
                })
                .collect()
        })
    }
}

/// The ETC1S global data of a file of `bytes`, whose level index ends at
/// `index_end`, of `levels` holding `images` images each: its codebooks, and
/// each image's color and (where the file has `alpha`) alpha, checked to lie
/// in its level.
fn etc1s_global(
    bytes: &[u8],
    index_end: usize,
    levels: &[Level],
    images: &[usize],
    alpha: bool,
) -> Result<Etc1s, AssetError> {
    let (at, len) = (u64_at(bytes, 64), u64_at(bytes, 72));
    let end = at
        .checked_add(len)
        .filter(|&e| at >= index_end as u64 && e <= bytes.len() as u64)
        .ok_or_else(|| bad("has its ETC1S global data outside the file"))?;
    let global = &bytes[at as usize..end as usize];
    let short = || bad("has short ETC1S global data");
    if (global.len() as u64) < ETC1S_HEADER {
        return Err(short());
    }
    let count = |at: usize| usize::from(u16::from_le_bytes([global[at], global[at + 1]]));
    let (endpoint_count, selector_count) = (count(0), count(2));
    let lengths = [4, 8, 12, 16].map(|at| u64::from(u32_at(global, at)));
    let image_count: usize = images.iter().sum();
    let total = ETC1S_HEADER + ETC1S_IMAGE * image_count as u64 + lengths.iter().sum::<u64>();
    if total > global.len() as u64 {
        return Err(short());
    }
    if endpoint_count == 0 || selector_count == 0 || lengths[..3].contains(&0) {
        return Err(bad("has empty ETC1S codebooks"));
    }
    let mut descs = global[ETC1S_HEADER as usize..].as_chunks::<20>().0.iter();
    let mut out = Vec::with_capacity(image_count);
    for (level, &n) in levels.iter().zip(images) {
        let within = |offset: u32, length: u32| {
            let (offset, length) = (offset as usize, length as usize);
            (length > 0 && offset.checked_add(length)? <= level.length)
                .then(|| (level.offset + offset, level.offset + offset + length))
        };
        for _ in 0..n {
            let desc = descs.next().ok_or_else(short)?;
            let field = |i: usize| u32_at(desc, 4 * i);
            if field(0) & ETC1S_P_FRAME != 0 {
                return Err(bad("is ETC1S video, which this build does not read"));
            }
            let outside = || bad("has an ETC1S image outside its level");
            let color = within(field(1), field(2)).ok_or_else(outside)?;
            let alpha = if alpha {
                Some(within(field(3), field(4)).ok_or_else(outside)?)
            } else {
                None
            };
            out.push(Etc1sImage { color, alpha });
        }
    }
    let data = &global[(ETC1S_HEADER + ETC1S_IMAGE * image_count as u64) as usize..];
    let (endpoints, data) = data.split_at(lengths[0] as usize);
    let (selectors, data) = data.split_at(lengths[1] as usize);
    let tables = &data[..lengths[2] as usize];
    let codebooks = Codebooks::new(endpoint_count, endpoints, selector_count, selectors, tables)
        .ok_or_else(|| bad("has ETC1S codebooks that do not decode"))?;
    Ok(Etc1s {
        codebooks,
        images: out,
    })
}

/// The size of level `k` of a `width × height` texture.
pub fn level_size(width: u32, height: u32, k: u32) -> (u32, u32) {
    ((width >> k).max(1), (height >> k).max(1))
}

/// How many images level `k` of a texture of `layers`, `faces` and base
/// `depth` holds.
fn images_at(layers: u32, faces: u32, depth: u32, k: usize) -> usize {
    layers as usize * faces as usize * (depth >> k).max(1) as usize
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
    decode_image(&file, bytes, 0, sampled)
}

/// Every base image of the KTX2 file `bytes` ([`Ktx2::image_index`]'s
/// order: each layer's faces, each face's depth slices), each as
/// [`decode_ktx2`] gives the first.
///
/// # Errors
///
/// As [`decode_ktx2`].
pub fn decode_ktx2_images(
    bytes: &AssetBytes,
    sampled: SampledFormats,
) -> Result<Vec<RasterImage>, AssetError> {
    let file = Ktx2::parse(bytes)?;
    (0..file.images(0))
        .map(|index| decode_image(&file, bytes, index, sampled))
        .collect()
}

/// Base image `index` of `file`, read from `bytes`, as [`decode_ktx2`]
/// gives the first.
fn decode_image(
    file: &Ktx2<'_>,
    bytes: &AssetBytes,
    index: usize,
    sampled: SampledFormats,
) -> Result<RasterImage, AssetError> {
    let (width, height) = file.size();
    let format = file.format_for(0, sampled);
    let straight = file.alpha && !file.premultiplied;
    if straight && format != TextureFormat::Rgba8Unorm {
        // Straight alpha keeps the file's format only on an opaque level,
        // which its decoded texels tell.
        let mut texels = file.transcode_image(0, index, TextureFormat::Rgba8Unorm)?;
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
        peak: 1.0,
        recolor: false,
    };
    if !premultiplies
        && file.content == Ktx2Content::Texels(format)
        && let Some((start, end)) = file.stored_range(0, index)
    {
        return Ok(raster(Texels::slice(bytes.clone(), start, end)));
    }
    let mut texels = file.transcode_image(0, index, format)?;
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
