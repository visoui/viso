//! TIFF and BigTIFF: the chain of image directories, and an image's tiles
//! or strips decoded — stored, LZW, Deflate, PackBits, JPEG or WebP, with
//! the horizontal or floating-point predictor — into samples of 8, 16, 32
//! or 64 bits, unsigned, signed or floating.
//!
//! A directory's tags are read whole when the file opens; a tile or strip
//! is read on its own, by the byte range [`Image::chunk_range`] names, so a
//! reader over a remote file fetches only the chunks it draws.

use std::borrow::Cow;
use std::ops::Range;

use super::{ByteSource, IngestResult, lzw, malformed, unsupported};

/// The tags this reader looks at.
pub mod tag {
    pub const NEW_SUBFILE_TYPE: u16 = 254;
    pub const IMAGE_WIDTH: u16 = 256;
    pub const IMAGE_LENGTH: u16 = 257;
    pub const BITS_PER_SAMPLE: u16 = 258;
    pub const COMPRESSION: u16 = 259;
    pub const PHOTOMETRIC: u16 = 262;
    pub const STRIP_OFFSETS: u16 = 273;
    pub const SAMPLES_PER_PIXEL: u16 = 277;
    pub const ROWS_PER_STRIP: u16 = 278;
    pub const STRIP_BYTE_COUNTS: u16 = 279;
    pub const PLANAR_CONFIGURATION: u16 = 284;
    pub const PREDICTOR: u16 = 317;
    pub const TILE_WIDTH: u16 = 322;
    pub const TILE_LENGTH: u16 = 323;
    pub const TILE_OFFSETS: u16 = 324;
    pub const TILE_BYTE_COUNTS: u16 = 325;
    pub const EXTRA_SAMPLES: u16 = 338;
    pub const SAMPLE_FORMAT: u16 = 339;
    pub const JPEG_TABLES: u16 = 347;
    pub const MODEL_PIXEL_SCALE: u16 = 33550;
    pub const MODEL_TIEPOINT: u16 = 33922;
    pub const MODEL_TRANSFORMATION: u16 = 34264;
    pub const GEO_KEY_DIRECTORY: u16 = 34735;
    pub const GEO_DOUBLE_PARAMS: u16 = 34736;
    pub const GEO_ASCII_PARAMS: u16 = 34737;
    pub const GDAL_NODATA: u16 = 42113;
}

/// How a chunk's bytes are compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Lzw,
    Deflate,
    PackBits,
    Jpeg,
    WebP,
}

impl Compression {
    fn of(code: u64) -> IngestResult<Self> {
        Ok(match code {
            1 => Self::None,
            5 => Self::Lzw,
            8 | 32946 => Self::Deflate,
            32773 => Self::PackBits,
            7 => Self::Jpeg,
            50001 => Self::WebP,
            other => return Err(unsupported(format!("TIFF compression {other}"))),
        })
    }
}

/// How a sample's bits read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    Uint,
    Int,
    Float,
}

/// How an image is cut into chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// Tiles `width × height` pixels, row by row from the top left.
    Tiled { width: u32, height: u32 },
    /// Strips of `rows` rows, from the top.
    Striped { rows: u32 },
}

/// The georeferencing tags of an image, as stored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GeoTags {
    pub pixel_scale: Option<[f64; 3]>,
    /// `(i, j, k, x, y, z)`: raster point `(i, j, k)` is model point
    /// `(x, y, z)`.
    pub tiepoints: Vec<[f64; 6]>,
    /// The raster-to-model affine, row-major 4×4.
    pub transformation: Option<[f64; 16]>,
    pub key_directory: Vec<u16>,
    pub doubles: Vec<f64>,
    pub ascii: String,
}

impl GeoTags {
    /// Whether the image is georeferenced at all.
    pub fn is_empty(&self) -> bool {
        self.key_directory.is_empty() && self.transformation.is_none() && self.tiepoints.is_empty()
    }
}

/// One image of a TIFF: a full-resolution image, an overview of one or a
/// mask.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bits: u16,
    pub samples: u16,
    pub format: SampleFormat,
    pub compression: Compression,
    /// 1 none, 2 horizontal differencing, 3 floating point.
    pub predictor: u16,
    /// Each sample in its own chunks rather than pixels interleaved.
    pub planar: bool,
    pub layout: Layout,
    pub offsets: Vec<u64>,
    pub counts: Vec<u64>,
    /// A lower-resolution copy of another image.
    pub reduced: bool,
    /// A transparency mask of another image.
    pub mask: bool,
    pub photometric: u16,
    /// What the samples past the color ones are (2 is straight alpha).
    pub extra_samples: Vec<u16>,
    pub jpeg_tables: Option<Vec<u8>>,
    /// The value that marks a pixel with no data.
    pub nodata: Option<f64>,
    pub geo: GeoTags,
}

/// A TIFF's images, in the order its directories chain.
#[derive(Debug, Clone, PartialEq)]
pub struct Tiff {
    pub little_endian: bool,
    pub big: bool,
    pub images: Vec<Image>,
}

/// Decoded samples, rows from the top, a pixel's samples together.
#[derive(Debug, Clone, PartialEq)]
pub enum Samples {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
    U32(Vec<u32>),
    I32(Vec<i32>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

impl Samples {
    /// The number of samples.
    pub fn len(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::I8(v) => v.len(),
            Self::U16(v) => v.len(),
            Self::I16(v) => v.len(),
            Self::U32(v) => v.len(),
            Self::I32(v) => v.len(),
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
        }
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Sample `i` as a double.
    #[inline]
    pub fn get(&self, i: usize) -> f64 {
        match self {
            Self::U8(v) => f64::from(v[i]),
            Self::I8(v) => f64::from(v[i]),
            Self::U16(v) => f64::from(v[i]),
            Self::I16(v) => f64::from(v[i]),
            Self::U32(v) => f64::from(v[i]),
            Self::I32(v) => f64::from(v[i]),
            Self::F32(v) => f64::from(v[i]),
            Self::F64(v) => v[i],
        }
    }
}

/// A decoded tile or strip: `width × height` pixels of `samples` each.
#[derive(Debug, Clone, PartialEq)]
pub struct Chunk {
    pub width: u32,
    pub height: u32,
    pub samples: u16,
    pub data: Samples,
}

impl Chunk {
    /// Sample `band` of pixel `(x, y)`.
    #[inline]
    pub fn value(&self, x: u32, y: u32, band: u16) -> f64 {
        let i = (y as usize * self.width as usize + x as usize) * usize::from(self.samples)
            + usize::from(band);
        self.data.get(i)
    }
}

/// A field's type, and its size in bytes.
fn type_size(kind: u16) -> Option<usize> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => return None,
    })
}

/// One directory entry, its value bytes loaded.
struct Field<'a> {
    kind: u16,
    count: usize,
    bytes: Cow<'a, [u8]>,
}

/// Reads numbers of the file's byte order.
#[derive(Clone, Copy)]
struct Order(bool);

impl Order {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self.0 {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        }
    }

    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self.0 {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }
    }

    fn u64(self, b: &[u8]) -> u64 {
        let a: [u8; 8] = b[..8].try_into().expect("eight bytes");
        if self.0 {
            u64::from_le_bytes(a)
        } else {
            u64::from_be_bytes(a)
        }
    }
}

impl Field<'_> {
    /// Value `i` as an unsigned integer.
    fn uint(&self, o: Order, i: usize) -> Option<u64> {
        let b = &self.bytes;
        Some(match self.kind {
            1 | 7 => u64::from(*b.get(i)?),
            3 => u64::from(o.u16(b.get(i * 2..i * 2 + 2)?)),
            4 | 13 => u64::from(o.u32(b.get(i * 4..i * 4 + 4)?)),
            16 | 18 => o.u64(b.get(i * 8..i * 8 + 8)?),
            6 => *b.get(i)? as i8 as u64,
            8 => o.u16(b.get(i * 2..i * 2 + 2)?) as i16 as u64,
            9 => o.u32(b.get(i * 4..i * 4 + 4)?) as i32 as u64,
            17 => o.u64(b.get(i * 8..i * 8 + 8)?),
            _ => return None,
        })
    }

    /// Value `i` as a double.
    fn float(&self, o: Order, i: usize) -> Option<f64> {
        let b = &self.bytes;
        Some(match self.kind {
            11 => f64::from(f32::from_bits(o.u32(b.get(i * 4..i * 4 + 4)?))),
            12 => f64::from_bits(o.u64(b.get(i * 8..i * 8 + 8)?)),
            5 => {
                let n = o.u32(b.get(i * 8..i * 8 + 4)?);
                let d = o.u32(b.get(i * 8 + 4..i * 8 + 8)?);
                f64::from(n) / f64::from(d.max(1))
            }
            10 => {
                let n = o.u32(b.get(i * 8..i * 8 + 4)?) as i32;
                let d = o.u32(b.get(i * 8 + 4..i * 8 + 8)?) as i32;
                f64::from(n) / f64::from(if d == 0 { 1 } else { d })
            }
            6 | 8 | 9 | 17 => self.uint(o, i)? as i64 as f64,
            _ => self.uint(o, i)? as f64,
        })
    }

    fn uints(&self, o: Order) -> Vec<u64> {
        (0..self.count).filter_map(|i| self.uint(o, i)).collect()
    }

    fn floats(&self, o: Order) -> Vec<f64> {
        (0..self.count).filter_map(|i| self.float(o, i)).collect()
    }

    fn text(&self) -> String {
        let b: &[u8] = &self.bytes;
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).into_owned()
    }
}

/// The most directories a file is read for: a guard against a cycle.
const MAX_IMAGES: usize = 256;

impl Tiff {
    /// The TIFF `src` holds: its header and every directory.
    ///
    /// # Errors
    ///
    /// A file that is not a TIFF, is cut short, or uses what this reader
    /// does not read; [`NeedBytes`](super::IngestError::NeedBytes) from a
    /// prefix that stops short of a directory.
    pub fn read(src: &(impl ByteSource + ?Sized)) -> IngestResult<Self> {
        let head = src.read(0, 8)?;
        let little_endian = match &head[..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Err(malformed("not a TIFF")),
        };
        let o = Order(little_endian);
        let (big, mut next) = match o.u16(&head[2..4]) {
            42 => (false, u64::from(o.u32(&head[4..8]))),
            43 => {
                let h = src.read(0, 16)?;
                if o.u16(&h[4..6]) != 8 {
                    return Err(malformed("a BigTIFF's offsets are not 8 bytes"));
                }
                (true, o.u64(&h[8..16]))
            }
            _ => return Err(malformed("not a TIFF")),
        };
        let mut images = Vec::new();
        let mut seen = Vec::new();
        while next != 0 {
            if seen.contains(&next) || images.len() >= MAX_IMAGES {
                return Err(malformed("the directories chain in a cycle"));
            }
            seen.push(next);
            let (image, after) = read_directory(src, o, big, next)?;
            if let Some(image) = image {
                images.push(image);
            }
            next = after;
        }
        if images.is_empty() {
            return Err(malformed("a TIFF with no image"));
        }
        Ok(Self {
            little_endian,
            big,
            images,
        })
    }
}

/// The directory at `at`: its image, if it is one this reader reads, and
/// where the next directory lies.
fn read_directory(
    src: &(impl ByteSource + ?Sized),
    o: Order,
    big: bool,
    at: u64,
) -> IngestResult<(Option<Image>, u64)> {
    let (count_len, entry_len, inline) = if big { (8, 20, 8) } else { (2, 12, 4) };
    let n = {
        let b = src.read(at, count_len)?;
        if big { o.u64(&b) } else { u64::from(o.u16(&b)) }
    };
    if n > 4096 {
        return Err(malformed("a directory of too many entries"));
    }
    let n = n as usize;
    let body = src.read(at + count_len as u64, n * entry_len + inline)?;
    let next = if big {
        o.u64(&body[n * entry_len..])
    } else {
        u64::from(o.u32(&body[n * entry_len..]))
    };
    let mut fields: Vec<(u16, Field<'_>)> = Vec::with_capacity(n);
    for e in 0..n {
        let b = &body[e * entry_len..(e + 1) * entry_len];
        let tag = o.u16(&b[0..2]);
        let kind = o.u16(&b[2..4]);
        let (count, value) = if big {
            (o.u64(&b[4..12]), &b[12..20])
        } else {
            (u64::from(o.u32(&b[4..8])), &b[8..12])
        };
        let Some(size) = type_size(kind) else {
            continue;
        };
        let len = usize::try_from(count)
            .ok()
            .and_then(|c| c.checked_mul(size))
            .filter(|&l| l <= 1 << 30)
            .ok_or_else(|| malformed("a field past any file"))?;
        let bytes = if len <= inline {
            Cow::Owned(value[..len].to_vec())
        } else {
            let off = if big {
                o.u64(value)
            } else {
                u64::from(o.u32(value))
            };
            Cow::Owned(src.read(off, len)?.into_owned())
        };
        fields.push((
            tag,
            Field {
                kind,
                count: count as usize,
                bytes,
            },
        ));
    }
    let get = |t: u16| fields.iter().find(|(tag, _)| *tag == t).map(|(_, f)| f);
    let uint = |t: u16, d: u64| get(t).and_then(|f| f.uint(o, 0)).unwrap_or(d);
    let (Some(width), Some(height)) = (
        get(tag::IMAGE_WIDTH).and_then(|f| f.uint(o, 0)),
        get(tag::IMAGE_LENGTH).and_then(|f| f.uint(o, 0)),
    ) else {
        return Ok((None, next));
    };
    let samples = uint(tag::SAMPLES_PER_PIXEL, 1).clamp(1, 64) as u16;
    let bits = get(tag::BITS_PER_SAMPLE).map_or(vec![1], |f| f.uints(o));
    let first = *bits.first().unwrap_or(&1);
    if bits.iter().any(|&b| b != first) {
        return Err(unsupported("samples of different sizes"));
    }
    let bits = first as u16;
    let format = match uint(tag::SAMPLE_FORMAT, 1) {
        1 | 4 => SampleFormat::Uint,
        2 => SampleFormat::Int,
        3 => SampleFormat::Float,
        other => return Err(unsupported(format!("sample format {other}"))),
    };
    let compression = Compression::of(uint(tag::COMPRESSION, 1))?;
    let tiled = get(tag::TILE_WIDTH).is_some();
    let (layout, offsets, counts) = if tiled {
        let layout = Layout::Tiled {
            width: uint(tag::TILE_WIDTH, 0) as u32,
            height: uint(tag::TILE_LENGTH, 0) as u32,
        };
        let offsets = get(tag::TILE_OFFSETS).map(|f| f.uints(o));
        let counts = get(tag::TILE_BYTE_COUNTS).map(|f| f.uints(o));
        (layout, offsets, counts)
    } else {
        let layout = Layout::Striped {
            rows: uint(tag::ROWS_PER_STRIP, height).min(height) as u32,
        };
        let offsets = get(tag::STRIP_OFFSETS).map(|f| f.uints(o));
        let counts = get(tag::STRIP_BYTE_COUNTS).map(|f| f.uints(o));
        (layout, offsets, counts)
    };
    let (Some(offsets), Some(counts)) = (offsets, counts) else {
        return Err(malformed("an image without chunk offsets"));
    };
    let subfile = uint(tag::NEW_SUBFILE_TYPE, 0);
    let geo = GeoTags {
        pixel_scale: get(tag::MODEL_PIXEL_SCALE)
            .map(|f| f.floats(o))
            .filter(|v| v.len() >= 3)
            .map(|v| [v[0], v[1], v[2]]),
        tiepoints: get(tag::MODEL_TIEPOINT)
            .map(|f| f.floats(o).as_chunks::<6>().0.to_vec())
            .unwrap_or_default(),
        transformation: get(tag::MODEL_TRANSFORMATION)
            .map(|f| f.floats(o))
            .filter(|v| v.len() >= 16)
            .map(|v| std::array::from_fn(|i| v[i])),
        key_directory: get(tag::GEO_KEY_DIRECTORY)
            .map(|f| f.uints(o).into_iter().map(|v| v as u16).collect())
            .unwrap_or_default(),
        doubles: get(tag::GEO_DOUBLE_PARAMS)
            .map(|f| f.floats(o))
            .unwrap_or_default(),
        ascii: get(tag::GEO_ASCII_PARAMS)
            .map(|f| String::from_utf8_lossy(&f.bytes).into_owned())
            .unwrap_or_default(),
    };
    let image = Image {
        width: width as u32,
        height: height as u32,
        bits,
        samples,
        format,
        compression,
        predictor: uint(tag::PREDICTOR, 1) as u16,
        planar: uint(tag::PLANAR_CONFIGURATION, 1) == 2,
        layout,
        offsets,
        counts,
        reduced: subfile & 1 != 0,
        mask: subfile & 4 != 0,
        photometric: uint(tag::PHOTOMETRIC, 1) as u16,
        extra_samples: get(tag::EXTRA_SAMPLES)
            .map(|f| f.uints(o).into_iter().map(|v| v as u16).collect())
            .unwrap_or_default(),
        jpeg_tables: get(tag::JPEG_TABLES).map(|f| f.bytes.to_vec()),
        nodata: get(tag::GDAL_NODATA).and_then(|f| f.text().trim().parse().ok()),
        geo,
    };
    image.check()?;
    Ok((Some(image), next))
}

impl Image {
    fn check(&self) -> IngestResult<()> {
        if self.width == 0 || self.height == 0 {
            return Err(malformed("an image of no pixels"));
        }
        if let Layout::Tiled { width, height } = self.layout
            && (width == 0 || height == 0)
        {
            return Err(malformed("tiles of no pixels"));
        }
        if let Layout::Striped { rows } = self.layout
            && rows == 0
        {
            return Err(malformed("strips of no rows"));
        }
        if !matches!(self.bits, 8 | 16 | 32 | 64) {
            return Err(unsupported(format!("{}-bit samples", self.bits)));
        }
        if self.format == SampleFormat::Float && !matches!(self.bits, 32 | 64) {
            return Err(unsupported(format!("{}-bit floats", self.bits)));
        }
        if self.offsets.len() != self.counts.len() || self.offsets.len() < self.chunk_count() {
            return Err(malformed("chunk offsets and counts disagree"));
        }
        Ok(())
    }

    /// The size of a whole chunk in pixels.
    pub fn chunk_size(&self) -> (u32, u32) {
        match self.layout {
            Layout::Tiled { width, height } => (width, height),
            Layout::Striped { rows } => (self.width, rows),
        }
    }

    /// The chunks across and down one plane.
    pub fn chunks_across_down(&self) -> (u32, u32) {
        let (w, h) = self.chunk_size();
        (self.width.div_ceil(w), self.height.div_ceil(h))
    }

    /// The chunks in all, every plane's.
    pub fn chunk_count(&self) -> usize {
        let (a, d) = self.chunks_across_down();
        let planes = if self.planar {
            usize::from(self.samples)
        } else {
            1
        };
        a as usize * d as usize * planes
    }

    /// The chunk holding column `cx` and row `cy` of chunks, of sample
    /// `plane` for a planar image.
    pub fn chunk_index(&self, cx: u32, cy: u32, plane: u16) -> usize {
        let (a, d) = self.chunks_across_down();
        let per_plane = a as usize * d as usize;
        let plane = if self.planar { usize::from(plane) } else { 0 };
        plane * per_plane + cy as usize * a as usize + cx as usize
    }

    /// Where chunk `index` lies in the file; `None` for a chunk the file
    /// leaves out (all no-data).
    pub fn chunk_range(&self, index: usize) -> Option<Range<u64>> {
        let (off, len) = (*self.offsets.get(index)?, *self.counts.get(index)?);
        (len > 0).then(|| off..off + len)
    }

    /// Chunk `index` read from `src` and decoded; `None` where the file
    /// leaves it out.
    ///
    /// # Errors
    ///
    /// As [`decode_chunk`](Self::decode_chunk), and a source that fails.
    pub fn read_chunk(
        &self,
        src: &(impl ByteSource + ?Sized),
        index: usize,
        little_endian: bool,
    ) -> IngestResult<Option<Chunk>> {
        let Some(range) = self.chunk_range(index) else {
            return Ok(None);
        };
        let bytes = src.read(range.start, (range.end - range.start) as usize)?;
        self.decode_chunk(index, &bytes, little_endian).map(Some)
    }

    /// The rows chunk `index` holds: a whole chunk's, or fewer in the last
    /// strip.
    fn chunk_rows(&self, index: usize) -> u32 {
        match self.layout {
            Layout::Tiled { height, .. } => height,
            Layout::Striped { rows } => {
                let (_, down) = self.chunks_across_down();
                let row = (index as u32 % down.max(1)) * rows;
                rows.min(self.height - row.min(self.height))
            }
        }
    }

    /// Chunk `index`'s `bytes` decoded, of a file of byte order
    /// `little_endian`.
    ///
    /// # Errors
    ///
    /// Bytes that do not decompress to the chunk's size.
    pub fn decode_chunk(
        &self,
        index: usize,
        bytes: &[u8],
        little_endian: bool,
    ) -> IngestResult<Chunk> {
        let (width, _) = self.chunk_size();
        let height = self.chunk_rows(index);
        let samples = if self.planar { 1 } else { self.samples };
        let per_row = width as usize * usize::from(samples);
        let size = usize::from(self.bits / 8);
        let want = per_row * height as usize * size;
        if matches!(self.compression, Compression::Jpeg | Compression::WebP) {
            return self.decode_picture(bytes, width, height, samples);
        }
        let mut raw = match self.compression {
            Compression::None => bytes.to_vec(),
            Compression::Lzw => lzw::decode(bytes, want)?,
            Compression::Deflate => inflate(bytes, want)?,
            Compression::PackBits => unpack_bits(bytes, want),
            Compression::Jpeg | Compression::WebP => unreachable!(),
        };
        if raw.len() < want {
            return Err(malformed(format!(
                "a chunk of {} bytes where {want} were due",
                raw.len()
            )));
        }
        raw.truncate(want);
        let float_predicted = self.predictor == 3;
        if float_predicted {
            if self.format != SampleFormat::Float {
                return Err(malformed("the floating-point predictor on integers"));
            }
            let mut planes = Vec::with_capacity(per_row * size);
            for row in raw.chunks_exact_mut(per_row * size) {
                undo_float_predictor(row, usize::from(samples), size, &mut planes);
            }
        } else if size > 1 && little_endian != cfg!(target_endian = "little") {
            for s in raw.chunks_exact_mut(size) {
                s.reverse();
            }
        }
        let data = samples_of(&raw, self.format, size);
        let mut data = data;
        if self.predictor == 2 {
            undo_horizontal(&mut data, per_row, usize::from(samples));
        } else if !matches!(self.predictor, 1 | 3) {
            return Err(unsupported(format!("predictor {}", self.predictor)));
        }
        Ok(Chunk {
            width,
            height,
            samples,
            data,
        })
    }

    /// A JPEG or WebP chunk, decoded by the image decoder: its pixels as
    /// eight-bit samples, as many as the image has.
    fn decode_picture(
        &self,
        bytes: &[u8],
        width: u32,
        height: u32,
        samples: u16,
    ) -> IngestResult<Chunk> {
        let stream: Cow<'_, [u8]> = match (&self.jpeg_tables, self.compression) {
            (Some(tables), Compression::Jpeg)
                if tables.len() > 4 && bytes.len() > 2 && bytes[..2] == [0xff, 0xd8] =>
            {
                // The tables' stream without its end, then the chunk's
                // without its start.
                let mut s = tables[..tables.len() - 2].to_vec();
                s.extend_from_slice(&bytes[2..]);
                Cow::Owned(s)
            }
            _ => Cow::Borrowed(bytes),
        };
        let image = viso_render::asset::decode_raster(&stream)
            .map_err(|e| malformed(format!("a chunk's picture: {e}")))?;
        let rgba = image
            .to_straight_rgba8()
            .ok_or_else(|| malformed("a chunk's picture has no pixels"))?;
        if (image.width, image.height) != (width, height) && image.height < height {
            return Err(malformed("a chunk's picture is not the chunk's size"));
        }
        let n = usize::from(samples.min(4));
        let mut data = Vec::with_capacity(width as usize * height as usize * n);
        for y in 0..height {
            for x in 0..width {
                let p = if x < image.width && y < image.height {
                    let i = (y as usize * image.width as usize + x as usize) * 4;
                    &rgba[i..i + 4]
                } else {
                    &[0, 0, 0, 0][..]
                };
                data.extend_from_slice(&p[..n]);
            }
        }
        Ok(Chunk {
            width,
            height,
            samples: n as u16,
            data: Samples::U8(data),
        })
    }
}

/// zlib bytes inflated; raw Deflate where the zlib header is missing.
fn inflate(bytes: &[u8], want: usize) -> IngestResult<Vec<u8>> {
    use zune_inflate::{DeflateDecoder, DeflateOptions};
    let options = DeflateOptions::default()
        .set_size_hint(want)
        .set_limit(want.max(1) + 64);
    let zlib = bytes.len() >= 2
        && bytes[0] & 0x0f == 8
        && (u16::from(bytes[0]) << 8 | u16::from(bytes[1])) % 31 == 0;
    let mut d = DeflateDecoder::new_with_options(bytes, options);
    if zlib {
        d.decode_zlib()
    } else {
        d.decode_deflate()
    }
    .map_err(|e| malformed(format!("a Deflate chunk: {e:?}")))
}

/// PackBits run-length bytes unpacked.
fn unpack_bits(bytes: &[u8], want: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(want);
    let mut i = 0;
    while i < bytes.len() && out.len() < want {
        let n = bytes[i] as i8;
        i += 1;
        if n >= 0 {
            let len = n as usize + 1;
            let end = (i + len).min(bytes.len());
            out.extend_from_slice(&bytes[i..end]);
            i = end;
        } else if n != -128 {
            if let Some(&b) = bytes.get(i) {
                out.resize(out.len() + (1 - n as isize) as usize, b);
            }
            i += 1;
        }
    }
    out
}

/// A row of floats stored by the floating-point predictor undone in place:
/// its bytes summed along the row, then gathered from their planes, most
/// significant first, into native-order values.
fn undo_float_predictor(row: &mut [u8], samples: usize, size: usize, planes: &mut Vec<u8>) {
    for i in samples..row.len() {
        row[i] = row[i].wrapping_add(row[i - samples]);
    }
    let n = row.len() / size;
    planes.clear();
    planes.extend_from_slice(row);
    for b in 0..size {
        // Plane `b` holds byte `b` counting from the most significant.
        let at = if cfg!(target_endian = "little") {
            size - 1 - b
        } else {
            b
        };
        for (v, &byte) in planes[b * n..(b + 1) * n].iter().enumerate() {
            row[v * size + at] = byte;
        }
    }
}

/// Native-order bytes as samples.
fn samples_of(raw: &[u8], format: SampleFormat, size: usize) -> Samples {
    fn each<const N: usize, T>(raw: &[u8], f: impl Fn([u8; N]) -> T) -> Vec<T> {
        raw.as_chunks::<N>().0.iter().map(|c| f(*c)).collect()
    }
    match (format, size) {
        (SampleFormat::Uint, 1) => Samples::U8(raw.to_vec()),
        (SampleFormat::Int, 1) => Samples::I8(raw.iter().map(|&b| b as i8).collect()),
        (SampleFormat::Uint, 2) => Samples::U16(each(raw, u16::from_ne_bytes)),
        (SampleFormat::Int, 2) => Samples::I16(each(raw, i16::from_ne_bytes)),
        (SampleFormat::Uint, 4) => Samples::U32(each(raw, u32::from_ne_bytes)),
        (SampleFormat::Int, 4) => Samples::I32(each(raw, i32::from_ne_bytes)),
        (SampleFormat::Float, 4) => Samples::F32(each(raw, f32::from_ne_bytes)),
        (SampleFormat::Float, 8) => Samples::F64(each(raw, f64::from_ne_bytes)),
        // 64-bit integers, read as doubles.
        (SampleFormat::Uint, _) => Samples::F64(each(raw, |b| u64::from_ne_bytes(b) as f64)),
        (_, _) => Samples::F64(each(raw, |b| i64::from_ne_bytes(b) as f64)),
    }
}

/// Horizontal differencing undone: each sample the sum of those before it
/// in its row of its band.
fn undo_horizontal(data: &mut Samples, per_row: usize, stride: usize) {
    macro_rules! sum {
        ($v:expr, $add:expr) => {
            for row in $v.chunks_mut(per_row) {
                for i in stride..row.len() {
                    row[i] = $add(row[i], row[i - stride]);
                }
            }
        };
    }
    match data {
        Samples::U8(v) => sum!(v, u8::wrapping_add),
        Samples::I8(v) => sum!(v, i8::wrapping_add),
        Samples::U16(v) => sum!(v, u16::wrapping_add),
        Samples::I16(v) => sum!(v, i16::wrapping_add),
        Samples::U32(v) => sum!(v, u32::wrapping_add),
        Samples::I32(v) => sum!(v, i32::wrapping_add),
        // Not used with floats; kept summed as written.
        Samples::F32(_) | Samples::F64(_) => {}
    }
}

/// Writing small little-endian TIFFs, for tests and benches.
#[doc(hidden)]
pub mod write {
    use super::*;

    /// A field to write: tag, type, and its values' bytes (little-endian).
    pub struct Tag(pub u16, pub u16, pub u32, pub Vec<u8>);

    pub fn shorts(tag: u16, v: &[u16]) -> Tag {
        Tag(
            tag,
            3,
            v.len() as u32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        )
    }

    pub fn longs(tag: u16, v: &[u32]) -> Tag {
        Tag(
            tag,
            4,
            v.len() as u32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        )
    }

    pub fn doubles(tag: u16, v: &[f64]) -> Tag {
        Tag(
            tag,
            12,
            v.len() as u32,
            v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        )
    }

    pub fn ascii(tag: u16, s: &str) -> Tag {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        Tag(tag, 2, b.len() as u32, b)
    }

    /// A row of floats as the floating-point predictor stores it: big-endian
    /// bytes gathered into planes, most significant first, then
    /// differenced along the row.
    pub fn float_predicted(row: &[f32]) -> Vec<u8> {
        let n = row.len();
        let mut planes = vec![0u8; n * 4];
        for (i, v) in row.iter().enumerate() {
            let be = v.to_be_bytes();
            for b in 0..4 {
                planes[b * n + i] = be[b];
            }
        }
        for i in (1..planes.len()).rev() {
            planes[i] = planes[i].wrapping_sub(planes[i - 1]);
        }
        planes
    }

    /// One image to write: its tags (offsets and counts filled in) and
    /// chunks.
    pub struct Ifd {
        pub tags: Vec<Tag>,
        pub chunks: Vec<Vec<u8>>,
        pub tiled: bool,
    }

    /// A little-endian classic TIFF of `ifds`: the directories, each
    /// with its out-of-line values, then every chunk, as a COG lays them.
    pub fn tiff(ifds: Vec<Ifd>) -> Vec<u8> {
        let size_of = |tags: &[Tag]| {
            2 + tags.len() * 12
                + 4
                + tags
                    .iter()
                    .map(|t| if t.3.len() > 4 { t.3.len() } else { 0 })
                    .sum::<usize>()
        };
        let mut all: Vec<(Vec<Tag>, Vec<Vec<u8>>, u16)> = ifds
            .into_iter()
            .map(|ifd| {
                let mut tags = ifd.tags;
                let (ot, ct) = if ifd.tiled {
                    (tag::TILE_OFFSETS, tag::TILE_BYTE_COUNTS)
                } else {
                    (tag::STRIP_OFFSETS, tag::STRIP_BYTE_COUNTS)
                };
                let counts: Vec<u32> = ifd.chunks.iter().map(|c| c.len() as u32).collect();
                tags.push(longs(ot, &vec![0; counts.len()]));
                tags.push(longs(ct, &counts));
                tags.sort_by_key(|t| t.0);
                (tags, ifd.chunks, ot)
            })
            .collect();
        let mut data_at = 8 + all.iter().map(|(t, _, _)| size_of(t)).sum::<usize>();
        for (tags, chunks, ot) in &mut all {
            let offsets: Vec<u32> = chunks
                .iter()
                .map(|c| {
                    let o = data_at as u32;
                    data_at += c.len();
                    o
                })
                .collect();
            let t = tags.iter_mut().find(|t| t.0 == *ot).expect("offsets");
            *t = longs(*ot, &offsets);
        }
        let mut out = b"II*\0\x08\0\0\0".to_vec();
        let mut at = 8;
        let count = all.len();
        for (k, (tags, _, _)) in all.iter().enumerate() {
            let size = size_of(tags);
            let n = tags.len();
            out.extend_from_slice(&(n as u16).to_le_bytes());
            let mut extra_at = at + 2 + n * 12 + 4;
            let mut extra = Vec::new();
            for t in tags {
                out.extend_from_slice(&t.0.to_le_bytes());
                out.extend_from_slice(&t.1.to_le_bytes());
                out.extend_from_slice(&t.2.to_le_bytes());
                if t.3.len() <= 4 {
                    let mut v = t.3.clone();
                    v.resize(4, 0);
                    out.extend_from_slice(&v);
                } else {
                    out.extend_from_slice(&(extra_at as u32).to_le_bytes());
                    extra.extend_from_slice(&t.3);
                    extra_at += t.3.len();
                }
            }
            let next = if k + 1 < count { at + size } else { 0 };
            out.extend_from_slice(&(next as u32).to_le_bytes());
            out.extend_from_slice(&extra);
            at += size;
        }
        for (_, chunks, _) in all {
            for c in chunks {
                out.extend_from_slice(&c);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::write::*;
    use super::*;

    fn ramp_u16(w: u32, h: u32) -> Vec<u16> {
        (0..w * h).map(|i| (i * 37 % 65521) as u16).collect()
    }

    /// `values` as horizontally differenced little-endian u16 rows.
    fn differenced(values: &[u16], w: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for row in values.chunks(w) {
            let mut prev = 0u16;
            for &v in row {
                out.extend_from_slice(&v.wrapping_sub(prev).to_le_bytes());
                prev = v;
            }
        }
        out
    }

    #[test]
    fn striped_lzw_with_the_horizontal_predictor_reads_back() {
        let (w, h) = (13u32, 7u32);
        let values = ramp_u16(w, h);
        // Two strips: 4 rows, then 3.
        let rows = 4;
        let strips: Vec<Vec<u8>> = values
            .chunks((w * rows) as usize)
            .map(|s| lzw::encode(&differenced(s, w as usize)))
            .collect();
        let file = tiff(vec![Ifd {
            tags: vec![
                longs(tag::IMAGE_WIDTH, &[w]),
                longs(tag::IMAGE_LENGTH, &[h]),
                shorts(tag::BITS_PER_SAMPLE, &[16]),
                shorts(tag::COMPRESSION, &[5]),
                shorts(tag::PREDICTOR, &[2]),
                longs(tag::ROWS_PER_STRIP, &[rows]),
            ],
            chunks: strips,
            tiled: false,
        }]);
        let t = Tiff::read(file.as_slice()).unwrap();
        let img = &t.images[0];
        assert_eq!((img.width, img.height, img.bits), (w, h, 16));
        assert_eq!(img.chunk_count(), 2);
        let mut got = Vec::new();
        for i in 0..2 {
            let c = img.read_chunk(file.as_slice(), i, true).unwrap().unwrap();
            assert_eq!(c.height, if i == 0 { 4 } else { 3 });
            let Samples::U16(v) = c.data else { panic!() };
            got.extend(v);
        }
        assert_eq!(got, values);
    }

    fn float_predicted(values: &[f32], w: usize) -> Vec<u8> {
        values
            .chunks(w)
            .flat_map(super::write::float_predicted)
            .collect()
    }

    #[test]
    fn tiled_deflate_floats_with_the_float_predictor_read_back() {
        let (w, h, tw, th) = (40u32, 20u32, 16u32, 16u32);
        let f = |x: u32, y: u32| (x as f32 * 1.5 - y as f32 * 0.25).sin() * 1000.0 + 10.0;
        let (across, down) = (w.div_ceil(tw), h.div_ceil(th));
        let mut tiles = Vec::new();
        for ty in 0..down {
            for tx in 0..across {
                let vals: Vec<f32> = (0..th)
                    .flat_map(|y| (0..tw).map(move |x| (x, y)))
                    .map(|(x, y)| f(tx * tw + x, ty * th + y))
                    .collect();
                tiles.push(miniz_oxide::deflate::compress_to_vec_zlib(
                    &float_predicted(&vals, tw as usize),
                    6,
                ));
            }
        }
        let file = tiff(vec![Ifd {
            tags: vec![
                longs(tag::IMAGE_WIDTH, &[w]),
                longs(tag::IMAGE_LENGTH, &[h]),
                shorts(tag::BITS_PER_SAMPLE, &[32]),
                shorts(tag::SAMPLE_FORMAT, &[3]),
                shorts(tag::COMPRESSION, &[8]),
                shorts(tag::PREDICTOR, &[3]),
                longs(tag::TILE_WIDTH, &[tw]),
                longs(tag::TILE_LENGTH, &[th]),
            ],
            chunks: tiles,
            tiled: true,
        }]);
        let t = Tiff::read(file.as_slice()).unwrap();
        let img = &t.images[0];
        assert_eq!(img.chunks_across_down(), (3, 2));
        let c = img
            .read_chunk(file.as_slice(), img.chunk_index(2, 1, 0), true)
            .unwrap()
            .unwrap();
        for (x, y) in [(0, 0), (5, 3), (7, 3)] {
            assert_eq!(c.value(x, y, 0) as f32, f(32 + x, 16 + y), "{x},{y}");
        }
    }

    #[test]
    fn big_endian_and_bigtiff_headers_read() {
        // A big-endian classic TIFF of one stored 2×1 u16 strip.
        let mut be = b"MM\0*\0\0\0\x08".to_vec();
        let entries: &[(u16, u16, u32, u32)] = &[
            (256, 3, 1, 2 << 16),
            (257, 3, 1, 1 << 16),
            (258, 3, 1, 16 << 16),
            (273, 4, 1, 8 + 2 + 6 * 12 + 4),
            (278, 3, 1, 1 << 16),
            (279, 4, 1, 4),
        ];
        be.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for &(t, k, n, v) in entries {
            be.extend_from_slice(&t.to_be_bytes());
            be.extend_from_slice(&k.to_be_bytes());
            be.extend_from_slice(&n.to_be_bytes());
            be.extend_from_slice(&v.to_be_bytes());
        }
        be.extend_from_slice(&[0; 4]);
        be.extend_from_slice(&[0x12, 0x34, 0xab, 0xcd]);
        let t = Tiff::read(be.as_slice()).unwrap();
        assert!(!t.little_endian);
        let c = t.images[0]
            .read_chunk(be.as_slice(), 0, false)
            .unwrap()
            .unwrap();
        assert_eq!(c.data, Samples::U16(vec![0x1234, 0xabcd]));

        // The same in a little-endian BigTIFF.
        let mut big = b"II+\0\x08\0\0\0".to_vec();
        big.extend_from_slice(&16u64.to_le_bytes());
        let n = 6u64;
        let data_at = 16 + 8 + n * 20 + 8;
        let entries: &[(u16, u16, u64, u64)] = &[
            (256, 3, 1, 2),
            (257, 3, 1, 1),
            (258, 3, 1, 8),
            (273, 16, 1, data_at),
            (277, 3, 1, 1),
            (279, 16, 1, 2),
        ];
        big.extend_from_slice(&n.to_le_bytes());
        for &(t, k, c, v) in entries {
            big.extend_from_slice(&t.to_le_bytes());
            big.extend_from_slice(&k.to_le_bytes());
            big.extend_from_slice(&c.to_le_bytes());
            big.extend_from_slice(&v.to_le_bytes());
        }
        big.extend_from_slice(&0u64.to_le_bytes());
        big.extend_from_slice(&[7, 9]);
        let t = Tiff::read(big.as_slice()).unwrap();
        assert!(t.big);
        let c = t.images[0]
            .read_chunk(big.as_slice(), 0, true)
            .unwrap()
            .unwrap();
        assert_eq!(c.data, Samples::U8(vec![7, 9]));
    }

    #[test]
    fn packbits_unpacks_and_bad_files_fail() {
        assert_eq!(
            unpack_bits(&[0xfe, 0xaa, 0x02, 0x80, 0x00, 0x2a], 6),
            [0xaa, 0xaa, 0xaa, 0x80, 0x00, 0x2a]
        );
        assert!(Tiff::read(b"nope, not a tiff".as_slice()).is_err());
        assert!(Tiff::read(b"II*\0\x08\0\0\0\0\0\0\0".as_slice()).is_err());
    }
}
