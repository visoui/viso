//! Reading geodata files the map draws: GeoTIFF and Cloud Optimized GeoTIFF
//! rasters ([`tiff`], [`geotiff`]), GeoPackage tiles and features
//! ([`gpkg`], over the read-only SQLite reader in [`sqlite`]), and WKB /
//! EWKB geometry ([`wkb`]).
//!
//! The readers pull bytes through a [`ByteSource`]: a file, a buffer in
//! memory, or a prefix of a remote file. A reader that runs past what a
//! prefix holds fails with [`IngestError::NeedBytes`] naming the range it
//! wanted, so a remote source fetches that range and tries again; reading
//! a tile names the one byte range the tile lies in, so only the tiles a
//! view shows are fetched.

pub mod geotiff;
pub mod gpkg;
mod lzw;
pub mod sqlite;
pub mod tiff;
pub mod wkb;

use std::borrow::Cow;
use std::ops::Range;

use crate::geo::{EARTH_RADIUS, LngLat, MAX_LATITUDE};

/// Why a file did not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IngestError {
    /// The bytes at `range` are needed and the source does not hold them.
    NeedBytes(Range<u64>),
    /// The file is not what it claims, or is cut short.
    Malformed(String),
    /// The file uses something this reader does not read.
    Unsupported(String),
    /// The source failed to read.
    Io(String),
}

impl std::fmt::Display for IngestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeedBytes(r) => write!(f, "bytes {}..{} are not loaded", r.start, r.end),
            Self::Malformed(why) => write!(f, "malformed: {why}"),
            Self::Unsupported(why) => write!(f, "unsupported: {why}"),
            Self::Io(why) => write!(f, "read failed: {why}"),
        }
    }
}

impl std::error::Error for IngestError {}

/// What the readers answer.
pub type IngestResult<T> = Result<T, IngestError>;

pub(crate) fn malformed(why: impl Into<String>) -> IngestError {
    IngestError::Malformed(why.into())
}

pub(crate) fn unsupported(why: impl Into<String>) -> IngestError {
    IngestError::Unsupported(why.into())
}

/// Bytes read by range.
pub trait ByteSource {
    /// The `len` bytes at `offset`. A range past the end is an error.
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>>;

    /// The source's length, when it is known.
    fn len(&self) -> Option<u64>;

    /// Whether the source is known to hold nothing.
    fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
}

impl ByteSource for [u8] {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        let start = usize::try_from(offset).map_err(|_| malformed("offset past the file"))?;
        start
            .checked_add(len)
            .and_then(|end| self.get(start..end))
            .map(Cow::Borrowed)
            .ok_or_else(|| malformed(format!("{len} bytes at {offset} past the file's end")))
    }

    fn len(&self) -> Option<u64> {
        Some(<[u8]>::len(self) as u64)
    }
}

impl ByteSource for Vec<u8> {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        self.as_slice().read(offset, len)
    }

    fn len(&self) -> Option<u64> {
        Some(self.as_slice().len() as u64)
    }
}

impl<S: ByteSource + ?Sized> ByteSource for &S {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        (**self).read(offset, len)
    }

    fn len(&self) -> Option<u64> {
        (**self).len()
    }
}

impl<S: ByteSource + ?Sized> ByteSource for std::sync::Arc<S> {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        (**self).read(offset, len)
    }

    fn len(&self) -> Option<u64> {
        (**self).len()
    }
}

/// A file on disk, read where it is asked.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug)]
pub struct FileSource {
    file: std::fs::File,
    len: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl FileSource {
    /// The file at `path`.
    ///
    /// # Errors
    ///
    /// When it does not open.
    pub fn open(path: impl AsRef<std::path::Path>) -> IngestResult<Self> {
        let file = std::fs::File::open(path).map_err(|e| IngestError::Io(e.to_string()))?;
        let len = file
            .metadata()
            .map_err(|e| IngestError::Io(e.to_string()))?
            .len();
        Ok(Self { file, len })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl ByteSource for FileSource {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        if offset.saturating_add(len as u64) > self.len {
            return Err(malformed(format!(
                "{len} bytes at {offset} past the file's end"
            )));
        }
        let mut buf = vec![0; len];
        read_at(&self.file, &mut buf, offset).map_err(|e| IngestError::Io(e.to_string()))?;
        Ok(Cow::Owned(buf))
    }

    fn len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(unix)]
fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

#[cfg(windows)]
fn read_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = std::os::windows::fs::FileExt::seek_read(file, buf, offset)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

#[cfg(not(any(unix, windows, target_arch = "wasm32")))]
fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = file;
    f.seek(SeekFrom::Start(offset))?;
    f.read_exact(buf)
}

/// The first bytes of a file, the rest of whose length may be known: a
/// read inside them answers, one past them asks for its range with
/// [`IngestError::NeedBytes`].
#[derive(Debug, Clone, Default)]
pub struct Prefix {
    pub bytes: Vec<u8>,
    /// The whole file's length, when known.
    pub total: Option<u64>,
}

impl ByteSource for Prefix {
    fn read(&self, offset: u64, len: usize) -> IngestResult<Cow<'_, [u8]>> {
        let end = offset.saturating_add(len as u64);
        if let Some(total) = self.total
            && end > total
        {
            return Err(malformed(format!(
                "{len} bytes at {offset} past the file's end"
            )));
        }
        if end > self.bytes.len() as u64 {
            return Err(IngestError::NeedBytes(offset..end));
        }
        Ok(Cow::Borrowed(&self.bytes[offset as usize..end as usize]))
    }

    fn len(&self) -> Option<u64> {
        self.total
    }
}

/// A coordinate reference system a reader places data in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crs {
    /// Longitude and latitude in degrees (EPSG:4326 and its kin).
    LngLat,
    /// Spherical Web Mercator meters (EPSG:3857).
    WebMercator,
    /// Another system, by its EPSG code if it has one: read, not placed.
    Other(u32),
}

impl Crs {
    /// The system of EPSG code `code`.
    pub fn from_epsg(code: u32) -> Self {
        match code {
            4326 | 4269 | 4258 | 4979 | 4167 | 7844 | 4283 | 4617 | 4019 => Self::LngLat,
            3857 | 900_913 | 3785 | 102_100 | 102_113 => Self::WebMercator,
            other => Self::Other(other),
        }
    }

    /// Whether points in it can be placed on the map.
    pub fn is_placed(self) -> bool {
        !matches!(self, Self::Other(_))
    }

    /// The place of point `(x, y)` in it.
    pub fn to_lng_lat(self, x: f64, y: f64) -> Option<LngLat> {
        match self {
            Self::LngLat => Some(LngLat::new(x, y)),
            Self::WebMercator => Some(LngLat::new(
                (x / EARTH_RADIUS).to_degrees(),
                (2.0 * (y / EARTH_RADIUS).exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees(),
            )),
            Self::Other(_) => None,
        }
    }

    /// Place `at` in it.
    pub fn from_lng_lat(self, at: LngLat) -> Option<[f64; 2]> {
        match self {
            Self::LngLat => Some([at.lon, at.lat]),
            Self::WebMercator => {
                let lat = at.lat.clamp(-MAX_LATITUDE, MAX_LATITUDE).to_radians();
                Some([
                    at.lon.to_radians() * EARTH_RADIUS,
                    (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln() * EARTH_RADIUS,
                ])
            }
            Self::Other(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_asks_for_what_it_lacks() {
        let p = Prefix {
            bytes: vec![1, 2, 3, 4],
            total: Some(10),
        };
        assert_eq!(&*p.read(1, 2).unwrap(), &[2, 3]);
        assert_eq!(p.read(2, 4), Err(IngestError::NeedBytes(2..6)));
        assert!(matches!(p.read(8, 4), Err(IngestError::Malformed(_))));
        let v: &[u8] = &[9, 8];
        assert!(v.read(1, 2).is_err());
    }

    #[test]
    fn mercator_round_trips() {
        let at = LngLat::new(13.4, 52.52);
        let m = Crs::WebMercator.from_lng_lat(at).unwrap();
        let back = Crs::WebMercator.to_lng_lat(m[0], m[1]).unwrap();
        assert!((back.lon - at.lon).abs() < 1e-9 && (back.lat - at.lat).abs() < 1e-9);
        assert_eq!(Crs::from_epsg(3857), Crs::WebMercator);
        assert_eq!(Crs::from_epsg(4326), Crs::LngLat);
        assert!(!Crs::from_epsg(32633).is_placed());
    }
}
