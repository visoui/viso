//! An OpenEXR file's headers: each part's channels, windows, tiling and
//! compression, and where its table of chunk offsets lies.

use super::bad;
use crate::raster::AssetError;

/// The bytes an OpenEXR file starts with.
pub(crate) const MAGIC: [u8; 4] = [0x76, 0x2f, 0x31, 0x01];

/// The version field's flags: one tiled part, names up to 255 bytes, parts
/// holding deep data, several parts.
const SINGLE_TILE: u32 = 1 << 9;
const LONG_NAMES: u32 = 1 << 10;
const NON_IMAGE: u32 = 1 << 11;
const MULTIPART: u32 = 1 << 12;

/// A channel's sample type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sample {
    Uint,
    Half,
    Float,
}

impl Sample {
    /// Bytes per sample.
    pub(super) fn size(self) -> usize {
        match self {
            Sample::Half => 2,
            Sample::Uint | Sample::Float => 4,
        }
    }
}

/// One channel of a part.
#[derive(Clone, Debug)]
pub(super) struct Channel {
    pub(super) name: String,
    pub(super) sample: Sample,
    /// Its values are perceptually linear (a hint the lossy codecs read).
    pub(super) linear: bool,
    /// It has a sample at every `x_sampling`-th column and
    /// `y_sampling`-th row.
    pub(super) x_sampling: i64,
    pub(super) y_sampling: i64,
}

/// How a part's chunks are compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Compression {
    None,
    Rle,
    Zips,
    Zip,
    Piz,
    Pxr24,
    B44,
    B44a,
    Dwaa,
    Dwab,
}

impl Compression {
    /// The compression a header's code names, or `None` for one this
    /// decoder does not read.
    fn from_code(code: u8) -> Option<Compression> {
        Some(match code {
            0 => Compression::None,
            1 => Compression::Rle,
            2 => Compression::Zips,
            3 => Compression::Zip,
            4 => Compression::Piz,
            5 => Compression::Pxr24,
            6 => Compression::B44,
            7 => Compression::B44a,
            8 => Compression::Dwaa,
            9 => Compression::Dwab,
            _ => return None,
        })
    }

    /// Scanlines per chunk of a scanline part.
    pub(super) fn lines(self) -> i64 {
        match self {
            Compression::None | Compression::Rle | Compression::Zips => 1,
            Compression::Zip | Compression::Pxr24 => 16,
            Compression::Piz | Compression::B44 | Compression::B44a | Compression::Dwaa => 32,
            Compression::Dwab => 256,
        }
    }
}

/// A box of pixel coordinates, both corners inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    pub(super) min_x: i64,
    pub(super) min_y: i64,
    pub(super) max_x: i64,
    pub(super) max_y: i64,
}

impl Window {
    pub(super) fn width(&self) -> i64 {
        self.max_x - self.min_x + 1
    }

    pub(super) fn height(&self) -> i64 {
        self.max_y - self.min_y + 1
    }
}

/// `a / b` rounded up, for positive `a` and `b`.
pub(super) fn ceil_div(a: i64, b: i64) -> i64 {
    (a + b - 1) / b
}

/// How a tiled part stores reduced levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Levels {
    One,
    Mipmap,
    Ripmap,
}

/// A tiled part's tile size and levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Tiles {
    pub(super) width: i64,
    pub(super) height: i64,
    pub(super) levels: Levels,
    /// Level sizes round up rather than down.
    pub(super) round_up: bool,
}

/// One part of a file, as its header describes it.
#[derive(Clone, Debug)]
pub(super) struct Part {
    pub(super) name: Option<String>,
    /// Sorted by name, as stored.
    pub(super) channels: Vec<Channel>,
    /// The compression code, read when the part's pixels are.
    pub(super) compression: u8,
    pub(super) data_window: Window,
    pub(super) tiles: Option<Tiles>,
    /// It holds deep data, which this decoder does not read.
    pub(super) deep: bool,
    /// A type this decoder does not know.
    pub(super) unknown_type: Option<String>,
    /// Red, green, blue and white x, y.
    pub(super) chromaticities: Option<[f32; 8]>,
    /// The chunks it has, when the header says.
    pub(super) chunk_count: Option<u64>,
    /// Where its chunk offset table starts.
    pub(super) table: usize,
}

impl Part {
    /// Its compression, or why it cannot be read.
    pub(super) fn compression(&self) -> Result<Compression, AssetError> {
        Compression::from_code(self.compression).ok_or_else(|| {
            let name = match self.compression {
                10 | 11 => "HTJ2K",
                12 => "ZSTD",
                _ => "unknown",
            };
            AssetError::Decode(format!(
                "the EXR's compression {} ({name}) is not one this decoder reads",
                self.compression
            ))
        })
    }

    /// Chunks in its full-resolution level: the first entries of its offset
    /// table.
    pub(super) fn level_zero_chunks(&self) -> Result<u64, AssetError> {
        let (w, h) = (self.data_window.width(), self.data_window.height());
        Ok(match self.tiles {
            Some(t) => (ceil_div(w, t.width) * ceil_div(h, t.height)) as u64,
            None => ceil_div(h, self.compression()?.lines()) as u64,
        })
    }

    /// Chunks in all its levels: the length of its offset table.
    fn all_chunks(&self) -> Result<u64, AssetError> {
        if self.deep && self.tiles.is_none() {
            // Deep scanlines are one line a chunk.
            return Ok(self.data_window.height() as u64);
        }
        let Some(t) = self.tiles else {
            return self.level_zero_chunks();
        };
        let (w, h) = (self.data_window.width(), self.data_window.height());
        let levels = |n: i64| -> u32 {
            // floor or ceil of log2(n), plus one.
            let floor = 63 - n.leading_zeros();
            let exact = n & (n - 1) == 0;
            if t.round_up && !exact {
                floor + 2
            } else {
                floor + 1
            }
        };
        let size = |n: i64, l: u32| -> i64 {
            let s = if t.round_up {
                (n + (1 << l) - 1) >> l
            } else {
                n >> l
            };
            s.max(1)
        };
        let tiles = |lw: i64, lh: i64| (ceil_div(lw, t.width) * ceil_div(lh, t.height)) as u64;
        Ok(match t.levels {
            Levels::One => tiles(w, h),
            Levels::Mipmap => (0..levels(w.max(h)))
                .map(|l| tiles(size(w, l), size(h, l)))
                .sum(),
            Levels::Ripmap => {
                let mut n = 0u64;
                for ly in 0..levels(h) {
                    for lx in 0..levels(w) {
                        n = n.saturating_add(tiles(size(w, lx), size(h, ly)));
                    }
                }
                n
            }
        })
    }
}

/// A file's parts in order.
pub(super) struct File {
    pub(super) parts: Vec<Part>,
    /// Each chunk starts with its part's number.
    pub(super) multipart: bool,
}

/// A reader of the bytes the headers are made of.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], AssetError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| bad("header is cut short"))?;
        let b = &self.bytes[self.at..end];
        self.at = end;
        Ok(b)
    }

    fn u8(&mut self) -> Result<u8, AssetError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, AssetError> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().unwrap_or_default(),
        ))
    }

    fn i32(&mut self) -> Result<i32, AssetError> {
        Ok(self.u32()? as i32)
    }

    /// A null-terminated name of at most `limit` bytes.
    fn name(&mut self, limit: usize) -> Result<&'a str, AssetError> {
        let rest = &self.bytes[self.at.min(self.bytes.len())..];
        let len = rest
            .iter()
            .take(limit + 1)
            .position(|&b| b == 0)
            .ok_or_else(|| bad("header has a name too long or cut short"))?;
        let name = std::str::from_utf8(&rest[..len])
            .map_err(|_| bad("header has a name that is not UTF-8"))?;
        self.at += len + 1;
        Ok(name)
    }
}

/// Reads a file's headers and finds each part's offset table.
pub(super) fn read(bytes: &[u8]) -> Result<File, AssetError> {
    if !bytes.starts_with(&MAGIC) {
        return Err(bad("has no OpenEXR signature"));
    }
    let mut cursor = Cursor { bytes, at: 4 };
    let version = cursor.u32()?;
    if version & 0xff != 2 {
        return Err(bad(&format!("is version {}, not 2", version & 0xff)));
    }
    let flags = version & !0xff;
    if flags & !(SINGLE_TILE | LONG_NAMES | NON_IMAGE | MULTIPART) != 0 {
        return Err(bad(&format!("has unknown version flags {flags:#x}")));
    }
    let multipart = flags & MULTIPART != 0;
    let limit = if flags & LONG_NAMES != 0 { 255 } else { 31 };
    let mut parts = Vec::new();
    loop {
        if multipart && !parts.is_empty() && bytes.get(cursor.at) == Some(&0) {
            cursor.at += 1;
            break;
        }
        let (mut part, kind) = header(&mut cursor, limit)?;
        // A multi-part file's type attribute says what each part is; a
        // single part's is optional, the version flags saying instead.
        let (tiled, deep) = match kind.as_deref() {
            Some(b"scanlineimage") => (false, false),
            Some(b"tiledimage") => (true, false),
            Some(b"deepscanline") => (false, true),
            Some(b"deeptile") => (true, true),
            Some(other) => {
                part.unknown_type = Some(String::from_utf8_lossy(other).into_owned());
                (part.tiles.is_some(), false)
            }
            None if multipart => return Err(bad("has a part with no type")),
            None => (flags & SINGLE_TILE != 0, flags & NON_IMAGE != 0),
        };
        part.deep = deep;
        if !tiled {
            part.tiles = None;
        } else if part.tiles.is_none() {
            return Err(bad("is tiled but states no tile size"));
        }
        validate(&part)?;
        parts.push(part);
        if !multipart {
            break;
        }
        if parts.len() > 1 << 16 {
            return Err(bad("has too many parts"));
        }
    }
    // The offset tables follow the headers, one per part in order.
    let mut at = cursor.at;
    let count = parts.len();
    for (i, part) in parts.iter_mut().enumerate() {
        part.table = at;
        if i + 1 == count {
            break;
        }
        let chunks = match part.chunk_count {
            Some(n) => n,
            None => part.all_chunks()?,
        };
        at = chunks
            .checked_mul(8)
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| at.checked_add(n))
            .filter(|&end| end <= bytes.len())
            .ok_or_else(|| bad("has an offset table past its end"))?;
    }
    Ok(File { parts, multipart })
}

/// One header: attributes up to an empty name.
/// The part and its type attribute.
fn header(cursor: &mut Cursor<'_>, limit: usize) -> Result<(Part, Option<Vec<u8>>), AssetError> {
    let mut part = Part {
        name: None,
        channels: Vec::new(),
        compression: 0,
        data_window: Window {
            min_x: 0,
            min_y: 0,
            max_x: -1,
            max_y: -1,
        },
        tiles: None,
        deep: false,
        unknown_type: None,
        chromaticities: None,
        chunk_count: None,
        table: 0,
    };
    let (mut seen_channels, mut seen_window, mut seen_compression) = (false, false, false);
    let mut kind = None;
    loop {
        let name = cursor.name(limit)?;
        if name.is_empty() {
            break;
        }
        let type_name = cursor.name(limit)?;
        let size = usize::try_from(cursor.i32()?)
            .map_err(|_| bad("header has a negative attribute size"))?;
        let value = cursor.take(size)?;
        match (name, type_name) {
            ("channels", "chlist") => {
                part.channels = channels(value, limit)?;
                seen_channels = true;
            }
            ("compression", "compression") => {
                let [code] = value else {
                    return Err(bad("header's compression is not one byte"));
                };
                part.compression = *code;
                seen_compression = true;
            }
            ("dataWindow", "box2i") => {
                part.data_window = window(value)?;
                seen_window = true;
            }
            ("tiles", "tiledesc") => part.tiles = Some(tiles(value)?),
            ("chromaticities", "chromaticities") => {
                if value.len() != 32 {
                    return Err(bad("header's chromaticities are not eight floats"));
                }
                let mut c = [0.0f32; 8];
                for (v, b) in c.iter_mut().zip(value.as_chunks::<4>().0) {
                    *v = f32::from_le_bytes(*b);
                }
                part.chromaticities = Some(c);
            }
            ("name", "string") => {
                part.name = Some(String::from_utf8_lossy(value).into_owned());
            }
            ("type", "string") => kind = Some(value.to_vec()),
            ("chunkCount", "int") => {
                let [a, b, c, d] = value else {
                    return Err(bad("header's chunk count is not an int"));
                };
                let n = i32::from_le_bytes([*a, *b, *c, *d]);
                part.chunk_count =
                    Some(u64::try_from(n).map_err(|_| bad("header's chunk count is negative"))?);
            }
            _ => {}
        }
    }
    if !seen_channels || !seen_window || !seen_compression {
        return Err(bad("header lacks its channels, data window or compression"));
    }
    Ok((part, kind))
}

/// A part's channels, windows and tiles are consistent with each other.
fn validate(part: &Part) -> Result<(), AssetError> {
    let w = part.data_window;
    if w.max_x < w.min_x || w.max_y < w.min_y {
        return Err(bad("has an empty data window"));
    }
    if part.channels.is_empty() {
        return Err(bad("has no channels"));
    }
    for pair in part.channels.windows(2) {
        if pair[0].name >= pair[1].name {
            return Err(bad("lists its channels out of order or twice"));
        }
    }
    for c in &part.channels {
        let (xs, ys) = (c.x_sampling, c.y_sampling);
        if xs < 1 || ys < 1 {
            return Err(bad(&format!("channel {:?} has a bad sampling", c.name)));
        }
        if w.min_x.rem_euclid(xs) != 0
            || w.min_y.rem_euclid(ys) != 0
            || w.width() % xs != 0
            || w.height() % ys != 0
        {
            return Err(bad(&format!(
                "channel {:?} is sampled off the data window's grid",
                c.name
            )));
        }
        if (part.tiles.is_some() || part.deep) && (xs != 1 || ys != 1) {
            return Err(bad(&format!(
                "channel {:?} is subsampled in a tiled or deep part",
                c.name
            )));
        }
    }
    Ok(())
}

/// A channel list: name, type, linearity, padding, sampling; an empty name
/// ends it.
fn channels(value: &[u8], limit: usize) -> Result<Vec<Channel>, AssetError> {
    let mut cursor = Cursor {
        bytes: value,
        at: 0,
    };
    let mut list = Vec::new();
    loop {
        let name = cursor.name(limit)?;
        if name.is_empty() {
            break;
        }
        let sample = match cursor.i32()? {
            0 => Sample::Uint,
            1 => Sample::Half,
            2 => Sample::Float,
            t => return Err(bad(&format!("channel {name:?} has unknown type {t}"))),
        };
        let linear = cursor.u8()? != 0;
        cursor.take(3)?;
        let x_sampling = i64::from(cursor.i32()?);
        let y_sampling = i64::from(cursor.i32()?);
        list.push(Channel {
            name: name.to_owned(),
            sample,
            linear,
            x_sampling,
            y_sampling,
        });
    }
    Ok(list)
}

fn window(value: &[u8]) -> Result<Window, AssetError> {
    if value.len() != 16 {
        return Err(bad("header has a window that is not four ints"));
    }
    let v = |i: usize| {
        i64::from(i32::from_le_bytes(
            value[i * 4..i * 4 + 4].try_into().unwrap_or_default(),
        ))
    };
    Ok(Window {
        min_x: v(0),
        min_y: v(1),
        max_x: v(2),
        max_y: v(3),
    })
}

fn tiles(value: &[u8]) -> Result<Tiles, AssetError> {
    let [a, b, c, d, e, f, g, h, mode] = value else {
        return Err(bad("header's tile description is not nine bytes"));
    };
    let width = i64::from(u32::from_le_bytes([*a, *b, *c, *d]));
    let height = i64::from(u32::from_le_bytes([*e, *f, *g, *h]));
    if width < 1 || height < 1 || width > i64::from(i32::MAX) || height > i64::from(i32::MAX) {
        return Err(bad("has an empty or huge tile size"));
    }
    let levels = match mode & 0x0f {
        0 => Levels::One,
        1 => Levels::Mipmap,
        2 => Levels::Ripmap,
        m => return Err(bad(&format!("has unknown tile level mode {m}"))),
    };
    let round_up = match mode >> 4 {
        0 => false,
        1 => true,
        r => return Err(bad(&format!("has unknown tile rounding mode {r}"))),
    };
    Ok(Tiles {
        width,
        height,
        levels,
        round_up,
    })
}
