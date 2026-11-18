//! GeoTIFF and Cloud Optimized GeoTIFF: where a TIFF's pixels lie on the
//! earth, its overviews, and its pixels resampled into the map's XYZ
//! tiles — as elevations for terrain and hillshade, or as imagery.
//!
//! A COG's directories and tile offsets lie at its start and each tile is
//! one byte range, so [`CogSource`] reads the start of the file once and
//! then only the tiles under the map tiles asked for, at the overview whose
//! resolution suits the tile's zoom.

use std::cell::RefCell;
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use viso_services::{ServiceError, ServiceResult};

use super::tiff::{Chunk, Image, Tiff};
use super::{ByteSource, Crs, IngestError, IngestResult, Prefix, malformed, unsupported};
use crate::geo::{EARTH_RADIUS, LngLatBounds, WorldPoint, tile_square};
use crate::raster::{Dem, encode_meters};
use crate::source::{TileId, TileReply, TileSource};

/// The GeoKeys this reader looks at.
mod key {
    pub const MODEL_TYPE: u16 = 1024;
    pub const RASTER_TYPE: u16 = 1025;
    pub const CITATION: u16 = 1026;
    pub const GEOGRAPHIC_TYPE: u16 = 2048;
    pub const PROJECTED_CS_TYPE: u16 = 3072;
    pub const PROJ_CITATION: u16 = 3073;
}

/// What an image's GeoKey directory says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GeoKeys {
    /// 1 projected, 2 geographic, 3 geocentric.
    pub model: Option<u16>,
    /// Raster points name pixel centers rather than corners.
    pub pixel_is_point: bool,
    pub geographic: Option<u16>,
    pub projected: Option<u16>,
    pub citation: String,
}

impl GeoKeys {
    /// The keys of `image`.
    pub fn of(image: &Image) -> Self {
        let g = &image.geo;
        let dir = &g.key_directory;
        let mut keys = Self::default();
        if dir.len() < 4 {
            return keys;
        }
        let n = usize::from(dir[3]);
        for k in dir[4..].as_chunks::<4>().0.iter().take(n) {
            let (id, location, count, value) = (k[0], k[1], k[2], k[3]);
            let short = (location == 0).then_some(value);
            let text = || {
                (location == super::tiff::tag::GEO_ASCII_PARAMS).then(|| {
                    let s = usize::from(value);
                    let e = (s + usize::from(count)).min(g.ascii.len());
                    g.ascii
                        .get(s.min(e)..e)
                        .unwrap_or("")
                        .trim_end_matches('|')
                        .to_owned()
                })
            };
            match id {
                key::MODEL_TYPE => keys.model = short,
                key::RASTER_TYPE => keys.pixel_is_point = short == Some(2),
                key::GEOGRAPHIC_TYPE => keys.geographic = short,
                key::PROJECTED_CS_TYPE => keys.projected = short,
                key::CITATION | key::PROJ_CITATION => {
                    if let Some(t) = text() {
                        keys.citation.push_str(&t);
                        keys.citation.push(' ');
                    }
                }
                _ => {}
            }
        }
        keys
    }

    /// The reference system the keys name.
    pub fn crs(&self) -> Crs {
        const USER_DEFINED: u16 = 32767;
        let mercator_named = {
            let c = self.citation.to_ascii_lowercase();
            c.contains("pseudo-mercator") || c.contains("pseudo mercator") || c.contains("3857")
        };
        match (self.model, self.projected, self.geographic) {
            (Some(1), Some(USER_DEFINED) | None, _) if mercator_named => Crs::WebMercator,
            (Some(1), Some(p), _) => Crs::from_epsg(u32::from(p)),
            (Some(2), _, Some(USER_DEFINED) | None) => Crs::LngLat,
            (Some(2), _, Some(g)) => Crs::from_epsg(u32::from(g)),
            (None, Some(p), _) => Crs::from_epsg(u32::from(p)),
            (None, None, Some(g)) => Crs::from_epsg(u32::from(g)),
            _ => Crs::Other(0),
        }
    }
}

/// Where an image's pixels lie: its reference system and the affine from
/// pixel corners `(column, row)` to model points,
/// `x = a + b·column + c·row`, `y = d + e·column + f·row`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Georef {
    pub crs: Crs,
    pub affine: [f64; 6],
}

impl Georef {
    /// The georeference of `image`.
    ///
    /// # Errors
    ///
    /// An image with no transformation, or only tiepoints without a scale.
    pub fn of(image: &Image) -> IngestResult<Self> {
        let keys = GeoKeys::of(image);
        let g = &image.geo;
        let mut affine = if let Some(m) = g.transformation {
            [m[3], m[0], m[1], m[7], m[4], m[5]]
        } else if let (Some(t), Some(s)) = (g.tiepoints.first(), g.pixel_scale) {
            [
                t[3] - t[0] * s[0],
                s[0],
                0.0,
                t[4] + t[1] * s[1],
                0.0,
                -s[1],
            ]
        } else {
            return Err(malformed("a GeoTIFF that places none of its pixels"));
        };
        if keys.pixel_is_point {
            // Raster points are pixel centers: the corner is half a pixel
            // up and left of them.
            affine[0] -= 0.5 * (affine[1] + affine[2]);
            affine[3] -= 0.5 * (affine[4] + affine[5]);
        }
        Ok(Self {
            crs: keys.crs(),
            affine,
        })
    }

    /// The model point of pixel corner `(column, row)`.
    pub fn to_model(&self, column: f64, row: f64) -> [f64; 2] {
        let [a, b, c, d, e, f] = self.affine;
        [a + b * column + c * row, d + e * column + f * row]
    }

    /// The pixel position of model point `(x, y)`.
    pub fn to_pixel(&self, x: f64, y: f64) -> Option<[f64; 2]> {
        let [a, b, c, d, e, f] = self.affine;
        let det = b * f - c * e;
        if det.abs() < 1e-300 {
            return None;
        }
        let (dx, dy) = (x - a, y - d);
        Some([(f * dx - c * dy) / det, (b * dy - e * dx) / det])
    }

    /// The georeference of an overview `kx` and `ky` times coarser.
    pub fn scaled(&self, kx: f64, ky: f64) -> Self {
        let [a, b, c, d, e, f] = self.affine;
        Self {
            crs: self.crs,
            affine: [a, b * kx, c * ky, d, e * kx, f * ky],
        }
    }

    /// The size of a pixel in model units, across.
    pub fn pixel_size(&self) -> f64 {
        self.affine[1].hypot(self.affine[4])
    }

    /// The places of an image `width × height` pixels.
    pub fn bounds(&self, width: u32, height: u32) -> Option<LngLatBounds> {
        let (w, h) = (f64::from(width), f64::from(height));
        let corners = [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)]
            .map(|(c, r)| self.to_model(c, r))
            .map(|[x, y]| self.crs.to_lng_lat(x, y));
        LngLatBounds::around(corners.into_iter().collect::<Option<Vec<_>>>()?)
    }
}

/// A GeoTIFF: its file, its georeference, and its full image and overviews
/// from the finest down.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoTiff {
    pub tiff: Tiff,
    pub georef: Georef,
    /// The images of the full resolution and its overviews, finest first,
    /// by index into the file's images.
    pub levels: Vec<usize>,
}

impl GeoTiff {
    /// The GeoTIFF `src` holds.
    ///
    /// # Errors
    ///
    /// As [`Tiff::read`]; a file that places none of its pixels.
    pub fn read(src: &(impl ByteSource + ?Sized)) -> IngestResult<Self> {
        Self::of(Tiff::read(src)?)
    }

    /// `tiff` read as a GeoTIFF.
    ///
    /// # Errors
    ///
    /// A file that places none of its pixels.
    pub fn of(tiff: Tiff) -> IngestResult<Self> {
        let full = tiff
            .images
            .iter()
            .position(|i| !i.reduced && !i.mask)
            .ok_or_else(|| malformed("a GeoTIFF of overviews and masks alone"))?;
        let georef = Georef::of(&tiff.images[full])?;
        let base = &tiff.images[full];
        let mut levels: Vec<usize> = (0..tiff.images.len())
            .filter(|&i| {
                let im = &tiff.images[i];
                i == full
                    || (im.reduced
                        && !im.mask
                        && im.samples == base.samples
                        && im.bits == base.bits
                        && im.width < base.width)
            })
            .collect();
        levels.sort_by_key(|&i| std::cmp::Reverse(tiff.images[i].width));
        Ok(Self {
            tiff,
            georef,
            levels,
        })
    }

    /// The full-resolution image.
    pub fn image(&self) -> &Image {
        &self.tiff.images[self.levels[0]]
    }

    /// Level `level`'s image and where its pixels lie.
    pub fn level(&self, level: usize) -> (&Image, Georef) {
        let base = self.image();
        let im = &self.tiff.images[self.levels[level]];
        let kx = f64::from(base.width) / f64::from(im.width);
        let ky = f64::from(base.height) / f64::from(im.height);
        (im, self.georef.scaled(kx, ky))
    }

    /// The places it covers.
    pub fn bounds(&self) -> Option<LngLatBounds> {
        let im = self.image();
        self.georef.bounds(im.width, im.height)
    }

    /// The coarsest level fine enough for a map tile of `tile_size` pixels
    /// at zoom `zoom`: its pixels no larger than the tile's; the finest
    /// when none is that fine.
    pub fn level_for(&self, zoom: u8, tile_size: u32) -> usize {
        let per_tile = match self.georef.crs {
            Crs::WebMercator => 2.0 * std::f64::consts::PI * EARTH_RADIUS,
            _ => 360.0,
        };
        let wanted = per_tile / (f64::from(tile_size) * f64::from(zoom).exp2());
        (0..self.levels.len())
            .rev()
            .find(|&l| self.level(l).1.pixel_size() <= wanted * 1.001)
            .unwrap_or(0)
    }

    /// What drawing map tile `tile` at `size` pixels from level `level`
    /// reads: the pixel positions it samples and the chunks under them.
    /// `None` when the tile misses the image.
    pub fn plan(&self, tile: TileId, size: u32, level: usize) -> IngestResult<Option<TilePlan>> {
        let (image, georef) = self.level(level);
        let crs = georef.crs;
        if !crs.is_placed() {
            return Err(unsupported(format!("drawing a GeoTIFF in {crs:?}")));
        }
        let (nw, side) = tile_square(tile);
        let n = size as usize;
        let at = |i: usize| (i as f64 + 0.5) / n as f64 * side;
        // Model x depends on the column alone, model y on the row alone.
        let model_x: Vec<f64> = (0..n)
            .map(|i| {
                let lon = WorldPoint::new(nw.x + at(i), nw.y).to_lng_lat().lon;
                match crs {
                    Crs::WebMercator => {
                        (nw.x + at(i) - 0.5) * 2.0 * std::f64::consts::PI * EARTH_RADIUS
                    }
                    _ => lon,
                }
            })
            .collect();
        let model_y: Vec<f64> = (0..n)
            .map(|j| {
                let lat = WorldPoint::new(nw.x, nw.y + at(j)).to_lng_lat().lat;
                match crs {
                    Crs::WebMercator => {
                        (0.5 - (nw.y + at(j))) * 2.0 * std::f64::consts::PI * EARTH_RADIUS
                    }
                    _ => lat,
                }
            })
            .collect();
        let mut pixels = Vec::with_capacity(n * n);
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for &y in &model_y {
            for &x in &model_x {
                let p = georef
                    .to_pixel(x, y)
                    .ok_or_else(|| malformed("an affine that maps nothing"))?;
                for k in 0..2 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
                pixels.push([p[0] as f32, p[1] as f32]);
            }
        }
        let (w, h) = (f64::from(image.width), f64::from(image.height));
        if hi[0] < -0.5 || hi[1] < -0.5 || lo[0] > w + 0.5 || lo[1] > h + 0.5 {
            return Ok(None);
        }
        let (cw, ch) = image.chunk_size();
        let (across, down) = image.chunks_across_down();
        // The pixels a bilinear tap reads: those whose centers bound the
        // pixel positions, past them only by a rounding's width.
        let clamp_x = |v: f64| ((v.max(0.0) as u32).min(image.width - 1)) / cw;
        let clamp_y = |v: f64| ((v.max(0.0) as u32).min(image.height - 1)) / ch;
        let first = |v: f64| (v - 0.5 + 1e-3).floor();
        let last = |v: f64| (v - 0.5 - 1e-3).ceil();
        let cx = clamp_x(first(lo[0]))..clamp_x(last(hi[0])).min(across - 1) + 1;
        let cy = clamp_y(first(lo[1]))..clamp_y(last(hi[1])).min(down - 1) + 1;
        let planes = if image.planar { image.samples } else { 1 };
        let mut chunks = Vec::new();
        for plane in 0..planes {
            for y in cy.clone() {
                for x in cx.clone() {
                    chunks.push(image.chunk_index(x, y, plane));
                }
            }
        }
        Ok(Some(TilePlan {
            level,
            size,
            columns: cx,
            rows: cy,
            chunks,
            pixels,
        }))
    }

    /// The byte ranges of the chunks `plan` reads, those the file holds.
    pub fn ranges(&self, plan: &TilePlan) -> Vec<(usize, Range<u64>)> {
        let (image, _) = self.level(plan.level);
        plan.chunks
            .iter()
            .filter_map(|&i| image.chunk_range(i).map(|r| (i, r)))
            .collect()
    }

    /// Decode chunk `index` of level `level`.
    ///
    /// # Errors
    ///
    /// As [`Image::decode_chunk`].
    pub fn decode(&self, level: usize, index: usize, bytes: &[u8]) -> IngestResult<Chunk> {
        let (image, _) = self.level(level);
        image.decode_chunk(index, bytes, self.tiff.little_endian)
    }

    /// The samples `plan` reads, in its chunks `chunks` (by the plan's
    /// chunk order, `None` for a chunk the file leaves out).
    pub fn sampler<'a>(&'a self, plan: &'a TilePlan, chunks: &'a [Option<Chunk>]) -> Sampler<'a> {
        let (image, _) = self.level(plan.level);
        Sampler {
            image,
            plan,
            chunks,
            nodata: image.nodata,
        }
    }

    /// Map tile `tile`'s elevations in meters from band 0, read from
    /// `src`; `None` where it misses the image.
    ///
    /// # Errors
    ///
    /// As [`plan`](Self::plan) and [`decode`](Self::decode).
    pub fn elevation_tile(
        &self,
        src: &(impl ByteSource + ?Sized),
        tile: TileId,
        size: u32,
    ) -> IngestResult<Option<Dem>> {
        let level = self.level_for(tile.z, size);
        let Some(plan) = self.plan(tile, size, level)? else {
            return Ok(None);
        };
        let chunks = self.read_plan(src, &plan)?;
        Ok(Some(self.sampler(&plan, &chunks).elevations()))
    }

    /// The chunks `plan` reads, read from `src`.
    ///
    /// # Errors
    ///
    /// A source that fails, or a chunk that does not decode.
    pub fn read_plan(
        &self,
        src: &(impl ByteSource + ?Sized),
        plan: &TilePlan,
    ) -> IngestResult<Vec<Option<Chunk>>> {
        let (image, _) = self.level(plan.level);
        plan.chunks
            .iter()
            .map(|&i| image.read_chunk(src, i, self.tiff.little_endian))
            .collect()
    }
}

/// What one map tile reads of a GeoTIFF level.
#[derive(Debug, Clone, PartialEq)]
pub struct TilePlan {
    pub level: usize,
    pub size: u32,
    /// The columns and rows of chunks it reads.
    pub columns: Range<u32>,
    pub rows: Range<u32>,
    /// The chunks, plane by plane, row by row.
    pub chunks: Vec<usize>,
    /// Each output pixel's center in the level's pixels, rows from the top.
    pub pixels: Vec<[f32; 2]>,
}

/// Samples of a level read through the chunks one tile needs.
pub struct Sampler<'a> {
    image: &'a Image,
    plan: &'a TilePlan,
    chunks: &'a [Option<Chunk>],
    nodata: Option<f64>,
}

impl Sampler<'_> {
    /// Sample `band` of pixel `(x, y)`, clamped to the image; `None` where
    /// it holds no data.
    #[inline]
    pub fn at(&self, x: i64, y: i64, band: u16) -> Option<f64> {
        let im = self.image;
        let x = x.clamp(0, i64::from(im.width) - 1) as u32;
        let y = y.clamp(0, i64::from(im.height) - 1) as u32;
        let (cw, ch) = im.chunk_size();
        let (cx, cy) = (x / cw, y / ch);
        if !self.plan.columns.contains(&cx) || !self.plan.rows.contains(&cy) {
            return None;
        }
        let across = self.plan.columns.len();
        let per_plane = across * self.plan.rows.len();
        let (plane, band_in) = if im.planar {
            (usize::from(band), 0)
        } else {
            (0, band)
        };
        let k = plane * per_plane
            + (cy - self.plan.rows.start) as usize * across
            + (cx - self.plan.columns.start) as usize;
        let chunk = self.chunks.get(k)?.as_ref()?;
        let (lx, ly) = (x - cx * cw, y - cy * ch);
        if ly >= chunk.height || band_in >= chunk.samples {
            return None;
        }
        let v = chunk.value(lx, ly, band_in);
        (!v.is_nan() && self.nodata != Some(v)).then_some(v)
    }

    /// Sample `band` at pixel position `p`, between the pixel centers.
    pub fn bilinear(&self, p: [f32; 2], band: u16) -> Option<f64> {
        let (x, y) = (f64::from(p[0]) - 0.5, f64::from(p[1]) - 0.5);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        if let Some(v) = self.within_chunk(x0, y0, fx, fy, band) {
            return v;
        }
        let taps = [
            (self.at(x0, y0, band), (1.0 - fx) * (1.0 - fy)),
            (self.at(x0 + 1, y0, band), fx * (1.0 - fy)),
            (self.at(x0, y0 + 1, band), (1.0 - fx) * fy),
            (self.at(x0 + 1, y0 + 1, band), fx * fy),
        ];
        let (mut sum, mut weight) = (0.0, 0.0);
        for (v, w) in taps {
            if w > 1e-9
                && let Some(v) = v
            {
                sum += v * w;
                weight += w;
            }
        }
        (weight > 1e-9).then(|| sum / weight)
    }

    /// [`bilinear`](Self::bilinear) where its four taps lie in one chunk
    /// and hold data; `None` to take the long way.
    #[inline]
    fn within_chunk(&self, x0: i64, y0: i64, fx: f64, fy: f64, band: u16) -> Option<Option<f64>> {
        let im = self.image;
        let (cw, ch) = im.chunk_size();
        if x0 < 0 || y0 < 0 || im.planar {
            return None;
        }
        let (x0, y0) = (x0 as u32, y0 as u32);
        let (cx, cy) = (x0 / cw, y0 / ch);
        if x0 + 1 >= im.width.min((cx + 1) * cw) || y0 + 1 >= im.height.min((cy + 1) * ch) {
            return None;
        }
        if !self.plan.columns.contains(&cx) || !self.plan.rows.contains(&cy) {
            return None;
        }
        let across = self.plan.columns.len();
        let k =
            (cy - self.plan.rows.start) as usize * across + (cx - self.plan.columns.start) as usize;
        let chunk = self.chunks.get(k)?.as_ref()?;
        let (lx, ly) = (x0 - cx * cw, y0 - cy * ch);
        if ly + 1 >= chunk.height || band >= chunk.samples {
            return None;
        }
        let v = [
            chunk.value(lx, ly, band),
            chunk.value(lx + 1, ly, band),
            chunk.value(lx, ly + 1, band),
            chunk.value(lx + 1, ly + 1, band),
        ];
        if v.iter().any(|v| v.is_nan() || self.nodata == Some(*v)) {
            return None;
        }
        let top = v[0] + (v[1] - v[0]) * fx;
        let bottom = v[2] + (v[3] - v[2]) * fx;
        Some(Some(top + (bottom - top) * fy))
    }

    fn inside(&self, p: [f32; 2]) -> bool {
        p[0] >= 0.0
            && p[1] >= 0.0
            && p[0] <= self.image.width as f32
            && p[1] <= self.image.height as f32
    }

    /// The tile's elevations from band 0, in meters; zero where the image
    /// holds none.
    pub fn elevations(&self) -> Dem {
        let n = self.plan.size;
        let meters = self
            .plan
            .pixels
            .iter()
            .map(|&p| {
                if self.inside(p) {
                    self.bilinear(p, 0).unwrap_or(0.0) as f32
                } else {
                    0.0
                }
            })
            .collect();
        Dem {
            width: n,
            height: n,
            meters,
        }
    }

    /// The tile as straight sRGB RGBA8: gray, gray and alpha, RGB or RGBA
    /// by the image's samples, each sample mapped from `range` onto
    /// `0..=255`; clear where the image holds no data.
    pub fn rgba(&self, range: (f64, f64)) -> Vec<u8> {
        let im = self.image;
        let alpha_band =
            (im.samples == 2 || im.samples >= 4).then_some(if im.samples == 2 { 1 } else { 3 });
        let span = (range.1 - range.0).max(1e-12);
        let to8 = |v: f64| (((v - range.0) / span).clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut out = Vec::with_capacity(self.plan.pixels.len() * 4);
        for &p in &self.plan.pixels {
            if !self.inside(p) {
                out.extend_from_slice(&[0; 4]);
                continue;
            }
            let get = |b: u16| self.bilinear(p, b);
            let px = match im.samples {
                1 | 2 => get(0).map(|g| [to8(g); 3]),
                _ => match (get(0), get(1), get(2)) {
                    (Some(r), Some(g), Some(b)) => Some([to8(r), to8(g), to8(b)]),
                    _ => None,
                },
            };
            match px {
                Some(c) => {
                    let a = alpha_band.and_then(get).map_or(255, to8);
                    out.extend_from_slice(&[c[0], c[1], c[2], a]);
                }
                None => out.extend_from_slice(&[0; 4]),
            }
        }
        out
    }
}

/// Byte ranges fetched as one: the whole range, and each chunk's in it.
type Run = (Range<u64>, Vec<(usize, Range<u64>)>);

/// What a [`CogSource`]'s tiles are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CogKind {
    /// Elevations in meters from band 0, for a terrain or hillshade layer
    /// reading [`DemEncoding::Meters`](crate::style::DemEncoding::Meters).
    Elevation,
    /// Imagery for a raster layer, its samples mapped from `range` onto
    /// full brightness.
    Imagery { range: (f64, f64) },
}

/// Fetches a byte range of a file, later.
pub type RangeReply = Pin<Box<dyn Future<Output = ServiceResult<Vec<u8>>>>>;

/// How far into a COG its first read reaches: its directories and tile
/// offsets lie there.
const HEAD: u64 = 16 * 1024;
/// The most reads opening a COG takes.
const HEAD_READS: usize = 12;
/// Chunks this close in the file are fetched in one range.
const MERGE_GAP: u64 = 32 * 1024;

enum Head {
    Unread,
    Loading(Vec<Waker>),
    Ready(Arc<GeoTiff>),
    Failed(ServiceError),
}

struct CogInner {
    fetch: Box<dyn Fn(Range<u64>) -> RangeReply>,
    head: RefCell<Head>,
    kind: CogKind,
    tile_size: u32,
}

/// Map tiles drawn from a Cloud Optimized GeoTIFF read by byte ranges: its
/// start once, then for each tile only the COG tiles under it, from the
/// overview that suits the tile's zoom. Decoding and resampling run on the
/// worker pool.
///
/// The fetcher may read a file, a buffer, or a remote file by HTTP range
/// requests.
#[derive(Clone)]
pub struct CogSource {
    inner: Rc<CogInner>,
}

impl std::fmt::Debug for CogSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CogSource")
            .field("kind", &self.inner.kind)
            .field("tile_size", &self.inner.tile_size)
            .finish_non_exhaustive()
    }
}

impl CogSource {
    /// Tiles of `kind` from the COG `fetch` reads ranges of, `tile_size`
    /// pixels across.
    pub fn new<F, R>(kind: CogKind, tile_size: u32, fetch: F) -> Self
    where
        F: Fn(Range<u64>) -> R + 'static,
        R: Future<Output = ServiceResult<Vec<u8>>> + 'static,
    {
        Self {
            inner: Rc::new(CogInner {
                fetch: Box::new(move |r| Box::pin(fetch(r))),
                head: RefCell::new(Head::Unread),
                kind,
                tile_size: tile_size.clamp(16, 2048),
            }),
        }
    }

    /// Tiles of `kind` from a COG in a buffer or a file, read on the
    /// worker pool.
    pub fn local(kind: CogKind, tile_size: u32, src: Arc<dyn ByteSource + Send + Sync>) -> Self {
        Self::new(kind, tile_size, move |r: Range<u64>| {
            let src = Arc::clone(&src);
            let (reply, _) = crate::load::off_loop(move || {
                src.read(r.start, (r.end - r.start) as usize)
                    .map(|b| b.into_owned())
                    .map_err(failed)
            });
            reply
        })
    }

    /// The COG's directories, read once.
    async fn head(inner: Rc<CogInner>) -> ServiceResult<Arc<GeoTiff>> {
        loop {
            let start = {
                let mut head = inner.head.borrow_mut();
                match &mut *head {
                    Head::Ready(g) => return Ok(Arc::clone(g)),
                    Head::Failed(e) => return Err(e.clone()),
                    Head::Loading(_) => false,
                    Head::Unread => {
                        *head = Head::Loading(Vec::new());
                        true
                    }
                }
            };
            if !start {
                WaitHead(&inner).await;
                continue;
            }
            let result = Self::read_head(&inner).await;
            let waiters = match std::mem::replace(
                &mut *inner.head.borrow_mut(),
                match &result {
                    Ok(g) => Head::Ready(Arc::clone(g)),
                    Err(e) => Head::Failed(e.clone()),
                },
            ) {
                Head::Loading(w) => w,
                _ => Vec::new(),
            };
            for w in waiters {
                w.wake();
            }
            return result;
        }
    }

    async fn read_head(inner: &CogInner) -> ServiceResult<Arc<GeoTiff>> {
        let mut prefix = Prefix {
            bytes: (inner.fetch)(0..HEAD).await?,
            total: None,
        };
        for _ in 0..HEAD_READS {
            match Tiff::read(&prefix) {
                Ok(t) => return GeoTiff::of(t).map(Arc::new).map_err(failed),
                Err(IngestError::NeedBytes(r)) => {
                    let have = prefix.bytes.len() as u64;
                    if r.end <= have {
                        return Err(failed(malformed("a read that asks for what it has")));
                    }
                    // Read on past what was asked: the next directory is
                    // likely just after.
                    let end = r.end.max(have * 2);
                    let more = (inner.fetch)(have..end).await?;
                    let short = (more.len() as u64) < end - have;
                    prefix.bytes.extend(more);
                    if short {
                        prefix.total = Some(prefix.bytes.len() as u64);
                    }
                }
                Err(e) => return Err(failed(e)),
            }
        }
        Err(failed(malformed(
            "a COG whose directories lie too far apart",
        )))
    }

    async fn tile(inner: Rc<CogInner>, tile: TileId) -> ServiceResult<Option<Vec<u8>>> {
        let cog = Self::head(Rc::clone(&inner)).await?;
        let size = inner.tile_size;
        let level = cog.level_for(tile.z, size);
        let Some(plan) = cog.plan(tile, size, level).map_err(failed)? else {
            return Ok(None);
        };
        // The chunks' ranges, those close together fetched as one.
        let mut ranges = cog.ranges(&plan);
        ranges.sort_by_key(|(_, r)| r.start);
        let mut runs: Vec<Run> = Vec::new();
        for (i, r) in ranges {
            match runs.last_mut() {
                Some((run, parts)) if r.start <= run.end + MERGE_GAP => {
                    run.end = run.end.max(r.end);
                    parts.push((i, r));
                }
                _ => runs.push((r.clone(), vec![(i, r)])),
            }
        }
        let mut pieces: Vec<(usize, Vec<u8>)> = Vec::new();
        for (run, parts) in runs {
            let bytes = (inner.fetch)(run.clone()).await?;
            for (i, r) in parts {
                let s = (r.start - run.start) as usize;
                let e = (r.end - run.start) as usize;
                let piece = bytes
                    .get(s..e)
                    .ok_or_else(|| failed(malformed("a range read came back short")))?;
                pieces.push((i, piece.to_vec()));
            }
        }
        let kind = inner.kind;
        let (reply, _) =
            crate::load::off_loop(move || render_tile(&cog, &plan, &pieces, kind).map_err(failed));
        reply.await.map(Some)
    }
}

/// A plan's tile drawn from the chunks `pieces` hold, as bytes a terrain or
/// raster layer reads.
fn render_tile(
    cog: &GeoTiff,
    plan: &TilePlan,
    pieces: &[(usize, Vec<u8>)],
    kind: CogKind,
) -> IngestResult<Vec<u8>> {
    let chunks: Vec<Option<Chunk>> = plan
        .chunks
        .iter()
        .map(|&i| {
            pieces
                .iter()
                .find(|(j, _)| *j == i)
                .map(|(_, b)| cog.decode(plan.level, i, b))
                .transpose()
        })
        .collect::<IngestResult<_>>()?;
    let sampler = cog.sampler(plan, &chunks);
    Ok(match kind {
        CogKind::Elevation => {
            let dem = sampler.elevations();
            encode_meters(&dem)
        }
        CogKind::Imagery { range } => {
            let px = sampler.rgba(range);
            let image =
                viso_render::asset::RasterImage::from_straight_rgba8(plan.size, plan.size, &px)
                    .map_err(|e| malformed(e.to_string()))?;
            viso_render::asset::texture::write(&image)
        }
    })
}

/// Waits until the head loading elsewhere is done.
struct WaitHead<'a>(&'a CogInner);

impl Future for WaitHead<'_> {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        match &mut *self.0.head.borrow_mut() {
            Head::Loading(waiters) => {
                waiters.push(cx.waker().clone());
                Poll::Pending
            }
            _ => Poll::Ready(()),
        }
    }
}

fn failed(e: IngestError) -> ServiceError {
    ServiceError::Failed(format!("GeoTIFF: {e}"))
}

impl TileSource for CogSource {
    fn request(&self, tile: TileId) -> TileReply {
        Box::pin(Self::tile(Rc::clone(&self.inner), tile))
    }
}

/// Writing COGs, for tests and benches.
#[doc(hidden)]
pub mod write {
    use super::super::tiff::tag;
    use super::super::tiff::write::*;
    use super::EARTH_RADIUS;

    /// A tiled Float32 Web Mercator COG, Deflate with the floating-point
    /// predictor, `w` pixels square over the world square with an overview
    /// half its size: elevation `f(x, y)` of the full image's pixel
    /// centers.
    pub fn cog(w: u32, tile: u32, f: impl Fn(f64, f64) -> f32) -> Vec<u8> {
        let world = 2.0 * std::f64::consts::PI * EARTH_RADIUS;
        let level = |w: u32, k: f64, reduced: bool| {
            let (across, down) = (w.div_ceil(tile), w.div_ceil(tile));
            let mut chunks = Vec::new();
            for ty in 0..down {
                for tx in 0..across {
                    let mut raw = Vec::new();
                    for y in 0..tile {
                        let row: Vec<f32> = (0..tile)
                            .map(|x| {
                                let (px, py) = (tx * tile + x, ty * tile + y);
                                if px < w && py < w {
                                    f((f64::from(px) + 0.5) * k, (f64::from(py) + 0.5) * k)
                                } else {
                                    0.0
                                }
                            })
                            .collect();
                        raw.extend(float_predicted(&row));
                    }
                    chunks.push(miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1));
                }
            }
            let mut tags = vec![
                longs(tag::IMAGE_WIDTH, &[w]),
                longs(tag::IMAGE_LENGTH, &[w]),
                shorts(tag::BITS_PER_SAMPLE, &[32]),
                shorts(tag::SAMPLE_FORMAT, &[3]),
                shorts(tag::COMPRESSION, &[8]),
                shorts(tag::PREDICTOR, &[3]),
                longs(tag::TILE_WIDTH, &[tile]),
                longs(tag::TILE_LENGTH, &[tile]),
            ];
            if reduced {
                tags.push(longs(tag::NEW_SUBFILE_TYPE, &[1]));
            } else {
                let px = world / f64::from(w);
                tags.push(doubles(tag::MODEL_PIXEL_SCALE, &[px, px, 0.0]));
                tags.push(doubles(
                    tag::MODEL_TIEPOINT,
                    &[0.0, 0.0, 0.0, -world / 2.0, world / 2.0, 0.0],
                ));
                // Projected, pixel is area, EPSG:3857.
                tags.push(shorts(
                    tag::GEO_KEY_DIRECTORY,
                    &[1, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, 3857],
                ));
            }
            Ifd {
                tags,
                chunks,
                tiled: true,
            }
        };
        tiff(vec![level(w, 1.0, false), level(w / 2, 2.0, true)])
    }
}

#[cfg(test)]
mod tests {
    use super::super::tiff::tag;
    use super::super::tiff::write::*;
    use super::write::cog;
    use super::*;

    #[test]
    fn a_cog_places_its_pixels_and_picks_its_overview_by_zoom() {
        let file = cog(64, 16, |x, y| (x + 1000.0 * y) as f32);
        let g = GeoTiff::read(file.as_slice()).unwrap();
        assert_eq!(g.georef.crs, Crs::WebMercator);
        assert_eq!(g.levels.len(), 2);
        let b = g.bounds().unwrap();
        assert!((b.east - 180.0).abs() < 1e-6 && (b.west + 180.0).abs() < 1e-6);
        // 64 pixels span the world: zoom 0 at 32 per tile takes the
        // overview, zoom 1 the full image.
        assert_eq!(g.level_for(0, 32), 1);
        assert_eq!(g.level_for(1, 32), 0);
        assert_eq!(g.level_for(9, 256), 0);
    }

    #[test]
    fn an_elevation_tile_resamples_the_cog_under_it() {
        let f = |x: f64, y: f64| (x * 3.0 + y * 0.5) as f32;
        let file = cog(256, 64, f);
        let g = GeoTiff::read(file.as_slice()).unwrap();
        // Tile 2/1/1 is the full image's pixels 64..128 each way; 64 pixels
        // across samples them one to one.
        let dem = g
            .elevation_tile(file.as_slice(), TileId::new(2, 1, 1), 64)
            .unwrap()
            .unwrap();
        for (x, y) in [(0u32, 0u32), (10, 33), (63, 63)] {
            let want = f(64.5 + f64::from(x), 64.5 + f64::from(y));
            let got = dem.meters[(y * 64 + x) as usize];
            assert!((got - want).abs() < 0.05, "{x},{y}: {got} {want}");
        }
        // Only the chunks under the tile are read.
        let plan = g.plan(TileId::new(2, 1, 1), 64, 0).unwrap().unwrap();
        assert!(plan.chunks.len() <= 9, "{:?}", plan.chunks);
        assert!(
            g.elevation_tile(file.as_slice(), TileId::new(30, 0, 0), 64)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_geographic_rgb_image_draws_where_it_lies_and_nowhere_else() {
        // 40 × 20 RGB pixels of 0.01°, pixel centers from 10.005°E 50.195°N,
        // in LZW strips of 8 rows, with a no-data value.
        let (w, h) = (40u32, 20u32);
        let px = |x: u32, y: u32| [(x * 6) as u8, (y * 12) as u8, if x == 0 { 9 } else { 200 }];
        let mut strips = Vec::new();
        for s in 0..h.div_ceil(8) {
            let mut raw = Vec::new();
            for y in s * 8..(s * 8 + 8).min(h) {
                for x in 0..w {
                    raw.extend_from_slice(&px(x, y));
                }
            }
            strips.push(super::super::lzw::encode(&raw));
        }
        let file = tiff(vec![Ifd {
            tags: vec![
                longs(tag::IMAGE_WIDTH, &[w]),
                longs(tag::IMAGE_LENGTH, &[h]),
                shorts(tag::BITS_PER_SAMPLE, &[8, 8, 8]),
                shorts(tag::SAMPLES_PER_PIXEL, &[3]),
                shorts(tag::PHOTOMETRIC, &[2]),
                shorts(tag::COMPRESSION, &[5]),
                longs(tag::ROWS_PER_STRIP, &[8]),
                doubles(tag::MODEL_PIXEL_SCALE, &[0.01, 0.01, 0.0]),
                doubles(tag::MODEL_TIEPOINT, &[0.0, 0.0, 0.0, 10.005, 50.195, 0.0]),
                // Geographic, pixel is point, EPSG:4326.
                shorts(
                    tag::GEO_KEY_DIRECTORY,
                    &[1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 2, 2048, 0, 1, 4326],
                ),
                ascii(tag::GDAL_NODATA, "9"),
            ],
            chunks: strips,
            tiled: false,
        }]);
        let g = GeoTiff::read(file.as_slice()).unwrap();
        assert_eq!(g.georef.crs, Crs::LngLat);
        let b = g.bounds().unwrap();
        assert!((b.west - 10.0).abs() < 1e-9 && (b.north - 50.2).abs() < 1e-9);
        assert!((b.east - 10.4).abs() < 1e-9 && (b.south - 50.0).abs() < 1e-9);
        let center = crate::geo::LngLat::new(10.2, 50.1).to_world();
        let tile = center.tile(12);
        let plan = g.plan(tile, 32, 0).unwrap().unwrap();
        let chunks = g.read_plan(file.as_slice(), &plan).unwrap();
        let rgba = g.sampler(&plan, &chunks).rgba((0.0, 255.0));
        // Some pixel of the tile shows the image, opaque, blue 200.
        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] == 255 && p[2] == 200)
        );
        // A tile far away misses it.
        let away = crate::geo::LngLat::new(-70.0, -30.0).to_world().tile(12);
        assert!(g.plan(away, 32, 0).unwrap().is_none());
        // The no-data column reads clear: sample its pixels directly.
        let whole = TilePlan {
            level: 0,
            size: 1,
            columns: 0..1,
            rows: 0..3,
            chunks: vec![0, 1, 2],
            pixels: vec![[0.5, 0.5]],
        };
        let all: Vec<_> = (0..3)
            .map(|i| g.image().read_chunk(file.as_slice(), i, true).unwrap())
            .collect();
        let s = g.sampler(&whole, &all);
        assert_eq!(s.at(0, 5, 2), None);
        assert_eq!(s.at(1, 5, 2), Some(200.0));
        assert_eq!(s.at(3, 17, 1), Some(204.0));
    }

    #[test]
    fn a_cog_source_reads_its_head_then_only_the_tiles_drawn() {
        use std::cell::Cell;
        let file: Rc<Vec<u8>> = Rc::new(cog(512, 32, |x, y| (x * 7.0 + y * 0.1).sin() as f32));
        let reads = Rc::new(Cell::new(0usize));
        let bytes = Rc::new(Cell::new(0u64));
        let source = {
            let (file, reads, bytes) = (Rc::clone(&file), Rc::clone(&reads), Rc::clone(&bytes));
            CogSource::new(CogKind::Elevation, 64, move |r: Range<u64>| {
                reads.set(reads.get() + 1);
                let end = (r.end as usize).min(file.len());
                bytes.set(bytes.get() + (end - r.start as usize) as u64);
                let out = file[r.start as usize..end].to_vec();
                async move { Ok(out) }
            })
        };
        let run = |reply: TileReply| {
            let mut reply = reply;
            let mut cx = Context::from_waker(Waker::noop());
            loop {
                if let Poll::Ready(r) = reply.as_mut().poll(&mut cx) {
                    return r;
                }
                viso_ui::work::run_inline(std::time::Duration::from_millis(5));
            }
        };
        let tile = run(source.request(TileId::new(2, 1, 1))).unwrap().unwrap();
        let dem = crate::raster::decode_dem(
            TileId::new(2, 1, 1),
            &tile,
            crate::style::DemEncoding::Meters,
        )
        .unwrap();
        assert_eq!((dem.width, dem.height), (64, 64));
        let shading = crate::raster::Shading {
            encoding: crate::style::DemEncoding::Meters,
            exaggeration: 0.5,
            shadow: crate::style::Color::BLACK,
            highlight: crate::style::Color::WHITE,
            illumination: 315.0,
        };
        let shade = crate::raster::hillshade(
            TileId::new(2, 1, 1),
            crate::raster::Around::alone(&dem),
            &shading,
        )
        .unwrap();
        assert_eq!((shade.width, shade.height), (64, 64));
        // Zoom 2 at 64 pixels reads the overview, 256 across: the tile's
        // first pixel is its pixel (64, 64), made of the full image's point
        // (129, 129).
        let want = (129.0f64 * 7.0 + 129.0 * 0.1).sin();
        assert!(
            (f64::from(dem.meters[0]) - want).abs() < 1e-4,
            "{} {want}",
            dem.meters[0]
        );
        let (first, before) = (reads.get(), bytes.get());
        let _ = run(source.request(TileId::new(2, 2, 1))).unwrap();
        // The head is not read again; the second tile fetched its chunks
        // in one merged range, a small part of the file.
        assert_eq!(reads.get(), first + 1);
        let read = bytes.get() - before;
        assert!(read * 8 < file.len() as u64, "{read} of {}", file.len());
    }
}
