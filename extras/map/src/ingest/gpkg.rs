//! GeoPackage: an SQLite file of tile pyramids and feature tables.
//!
//! Its tiles are served as the map's XYZ tiles where a pyramid lies on the
//! Web Mercator grid ([`GpkgTiles`], a [`TileSource`]); its features —
//! GeoPackage geometry blobs over WKB — read into [`GeoJson`] the view
//! draws through its style ([`GeoPackage::features`]).

use std::sync::Arc;

use super::sqlite::{Database, Row, SqlValue, Table};
use super::wkb::{self, Wkb};
use super::{ByteSource, Crs, IngestError, IngestResult, malformed, unsupported};
use crate::geo::EARTH_RADIUS;
use crate::geojson::{GeoFeature, GeoJson};
use crate::mvt::Value;
use crate::source::{TileId, TileReply, TileSource};

/// What a table of a GeoPackage holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    pub table: String,
    /// `"tiles"`, `"features"`, or an extension's kind.
    pub data_type: String,
    pub identifier: String,
    /// `[min_x, min_y, max_x, max_y]` in its reference system, if given.
    pub bounds: Option<[f64; 4]>,
    pub srs_id: Option<i64>,
}

/// One zoom level of a tile pyramid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileMatrix {
    pub zoom: i64,
    pub width: i64,
    pub height: i64,
    pub tile_width: i64,
    pub tile_height: i64,
    pub pixel_x: f64,
    pub pixel_y: f64,
}

/// A tile pyramid: its reference system, the box its matrices cover and
/// its levels.
#[derive(Debug, Clone, PartialEq)]
pub struct TileMatrixSet {
    pub table: String,
    pub crs: Crs,
    pub bounds: [f64; 4],
    pub matrices: Vec<TileMatrix>,
}

impl TileMatrixSet {
    /// The pyramid's tile at map tile `tile`: its zoom level, column and
    /// row, where its grid is the map's.
    pub fn locate(&self, tile: TileId) -> Option<(i64, i64, i64)> {
        if self.crs != Crs::WebMercator {
            return None;
        }
        let world = 2.0 * std::f64::consts::PI * EARTH_RADIUS;
        let span = world / f64::from(tile.z).exp2();
        let m = self.matrices.iter().find(|m| {
            let s = m.tile_width as f64 * m.pixel_x;
            (s - span).abs() <= span * 1e-6
        })?;
        // Where the matrix's top-left corner falls on the map's grid.
        let off_x = (self.bounds[0] + world / 2.0) / span;
        let off_y = (world / 2.0 - self.bounds[3]) / span;
        if (off_x - off_x.round()).abs() > 1e-6 || (off_y - off_y.round()).abs() > 1e-6 {
            return None;
        }
        let col = i64::from(tile.x) - off_x.round() as i64;
        let row = i64::from(tile.y) - off_y.round() as i64;
        ((0..m.width).contains(&col) && (0..m.height).contains(&row)).then_some((m.zoom, col, row))
    }

    /// The map zooms its levels match, finest last.
    pub fn zooms(&self) -> Option<(u8, u8)> {
        let world = 2.0 * std::f64::consts::PI * EARTH_RADIUS;
        let z: Vec<u8> = self
            .matrices
            .iter()
            .filter_map(|m| {
                let z = (world / (m.tile_width as f64 * m.pixel_x)).log2();
                ((z - z.round()).abs() < 1e-6 && (0.0..=30.0).contains(&z)).then(|| z.round() as u8)
            })
            .collect();
        Some((*z.iter().min()?, *z.iter().max()?))
    }
}

/// A GeoPackage geometry blob's header and its geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct GpkgGeometry {
    pub srs_id: i32,
    /// `[min_x, max_x, min_y, max_y]`, when the blob gives it.
    pub envelope: Option<[f64; 4]>,
    /// `None` for an empty geometry.
    pub geometry: Option<Wkb>,
}

/// A GeoPackage geometry blob read.
///
/// # Errors
///
/// A blob without the `GP` header, or WKB that does not read.
pub fn geometry_blob(b: &[u8]) -> IngestResult<GpkgGeometry> {
    if b.len() < 8 || &b[..2] != b"GP" {
        return Err(malformed("not a GeoPackage geometry"));
    }
    let flags = b[3];
    let le = flags & 1 != 0;
    let srs = [b[4], b[5], b[6], b[7]];
    let srs_id = if le {
        i32::from_le_bytes(srs)
    } else {
        i32::from_be_bytes(srs)
    };
    let doubles = match (flags >> 1) & 7 {
        0 => 0,
        1 => 4,
        2 | 3 => 6,
        4 => 8,
        _ => return Err(malformed("a GeoPackage envelope of no kind")),
    };
    let body = 8 + doubles * 8;
    let env = b
        .get(8..body)
        .ok_or_else(|| malformed("a GeoPackage envelope cut short"))?;
    let f = |i: usize| {
        let c: [u8; 8] = env[i * 8..i * 8 + 8].try_into().expect("eight bytes");
        if le {
            f64::from_le_bytes(c)
        } else {
            f64::from_be_bytes(c)
        }
    };
    let envelope = (doubles >= 4).then(|| [f(0), f(1), f(2), f(3)]);
    if flags & 0x20 != 0 {
        return Err(unsupported("an extended GeoPackage geometry"));
    }
    let geometry = if flags & 0x10 != 0 {
        None
    } else {
        Some(wkb::read(&b[body..])?.geometry)
    };
    Ok(GpkgGeometry {
        srs_id,
        envelope,
        geometry,
    })
}

/// A GeoPackage, opened for reading.
#[derive(Debug)]
pub struct GeoPackage<S> {
    pub db: Database<S>,
}

fn text(row: &Row, t: &Table, col: &str) -> Option<String> {
    row.values
        .get(t.column(col)?)
        .and_then(SqlValue::as_str)
        .map(str::to_owned)
}

fn int(row: &Row, t: &Table, col: &str) -> Option<i64> {
    row.values.get(t.column(col)?).and_then(SqlValue::as_i64)
}

fn real(row: &Row, t: &Table, col: &str) -> Option<f64> {
    row.values.get(t.column(col)?).and_then(SqlValue::as_f64)
}

impl<S: ByteSource> GeoPackage<S> {
    /// The GeoPackage `src` holds.
    ///
    /// # Errors
    ///
    /// A file that is not an SQLite database, or one without a GeoPackage's
    /// contents table.
    pub fn open(src: S) -> IngestResult<Self> {
        let db = Database::open(src)?;
        db.table("gpkg_contents")?;
        Ok(Self { db })
    }

    /// Every table the package lists.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn contents(&self) -> IngestResult<Vec<Content>> {
        let t = self.db.table("gpkg_contents")?;
        let mut out = Vec::new();
        self.db.rows(&t, &mut |row| {
            let b = [
                real(&row, &t, "min_x"),
                real(&row, &t, "min_y"),
                real(&row, &t, "max_x"),
                real(&row, &t, "max_y"),
            ];
            out.push(Content {
                table: text(&row, &t, "table_name").unwrap_or_default(),
                data_type: text(&row, &t, "data_type").unwrap_or_default(),
                identifier: text(&row, &t, "identifier").unwrap_or_default(),
                bounds: b
                    .iter()
                    .all(Option::is_some)
                    .then(|| b.map(|v| v.unwrap_or(0.0))),
                srs_id: int(&row, &t, "srs_id"),
            });
            true
        })?;
        Ok(out)
    }

    /// The reference system of `srs_id`.
    ///
    /// # Errors
    ///
    /// A page that does not read.
    pub fn crs(&self, srs_id: i64) -> IngestResult<Crs> {
        // The package's reserved systems: undefined Cartesian and geographic.
        if srs_id == 0 {
            return Ok(Crs::LngLat);
        }
        let t = self.db.table("gpkg_spatial_ref_sys")?;
        let row = self
            .db
            .lookup(&t, &["srs_id"], &[SqlValue::Int(srs_id)])?
            .ok_or_else(|| malformed(format!("no reference system {srs_id}")))?;
        let org = text(&row, &t, "organization").unwrap_or_default();
        let code = int(&row, &t, "organization_coordsys_id").unwrap_or(srs_id);
        Ok(if org.eq_ignore_ascii_case("EPSG") || org.is_empty() {
            Crs::from_epsg(code as u32)
        } else {
            Crs::Other(code as u32)
        })
    }

    /// The pyramid of tile table `table`.
    ///
    /// # Errors
    ///
    /// No such pyramid, or a page that does not read.
    pub fn tile_matrix_set(&self, table: &str) -> IngestResult<TileMatrixSet> {
        let set = self.db.table("gpkg_tile_matrix_set")?;
        let row = self
            .db
            .lookup(&set, &["table_name"], &[SqlValue::Text(table.to_owned())])?
            .ok_or_else(|| malformed(format!("no tile pyramid {table}")))?;
        let crs = self.crs(int(&row, &set, "srs_id").unwrap_or(0))?;
        let bounds = [
            real(&row, &set, "min_x").unwrap_or(0.0),
            real(&row, &set, "min_y").unwrap_or(0.0),
            real(&row, &set, "max_x").unwrap_or(0.0),
            real(&row, &set, "max_y").unwrap_or(0.0),
        ];
        let m = self.db.table("gpkg_tile_matrix")?;
        let mut matrices = Vec::new();
        self.db.rows(&m, &mut |row| {
            if text(&row, &m, "table_name").is_some_and(|n| n.eq_ignore_ascii_case(table)) {
                matrices.push(TileMatrix {
                    zoom: int(&row, &m, "zoom_level").unwrap_or(0),
                    width: int(&row, &m, "matrix_width").unwrap_or(0),
                    height: int(&row, &m, "matrix_height").unwrap_or(0),
                    tile_width: int(&row, &m, "tile_width").unwrap_or(256),
                    tile_height: int(&row, &m, "tile_height").unwrap_or(256),
                    pixel_x: real(&row, &m, "pixel_x_size").unwrap_or(1.0),
                    pixel_y: real(&row, &m, "pixel_y_size").unwrap_or(1.0),
                });
            }
            true
        })?;
        matrices.sort_by_key(|m| m.zoom);
        Ok(TileMatrixSet {
            table: table.to_owned(),
            crs,
            bounds,
            matrices,
        })
    }

    /// The bytes of tile `(column, row)` at level `zoom` of tile table
    /// `table`: an image, or a vector tile of the vector-tiles extension.
    ///
    /// # Errors
    ///
    /// No such table, or a page that does not read.
    pub fn tile(
        &self,
        table: &Table,
        zoom: i64,
        column: i64,
        row: i64,
    ) -> IngestResult<Option<Vec<u8>>> {
        let key = [
            SqlValue::Int(zoom),
            SqlValue::Int(column),
            SqlValue::Int(row),
        ];
        let found = self
            .db
            .lookup(table, &["zoom_level", "tile_column", "tile_row"], &key)?;
        let Some(found) = found else {
            return Ok(None);
        };
        let at = table
            .column("tile_data")
            .ok_or_else(|| malformed("a tile table without tile_data"))?;
        Ok(found
            .values
            .get(at)
            .and_then(SqlValue::as_bytes)
            .map(<[u8]>::to_vec))
    }

    /// The features of feature table `table`, placed: their geometry from
    /// the table's geometry column, their other columns as properties and
    /// their integer key as id. Geometries of a system that cannot be
    /// placed are left out.
    ///
    /// # Errors
    ///
    /// No such table, a geometry that does not read, or a page that does
    /// not read.
    pub fn features(&self, table: &str) -> IngestResult<GeoJson> {
        let gc = self.db.table("gpkg_geometry_columns")?;
        let row = self
            .db
            .lookup(&gc, &["table_name"], &[SqlValue::Text(table.to_owned())])?
            .ok_or_else(|| malformed(format!("no geometry column for {table}")))?;
        let column = text(&row, &gc, "column_name").unwrap_or_else(|| "geom".to_owned());
        let srs = int(&row, &gc, "srs_id").unwrap_or(0);
        let crs = self.crs(srs)?;
        let t = self.db.table(table)?;
        let gi = t
            .column(&column)
            .ok_or_else(|| malformed(format!("no column {column}")))?;
        let mut out = GeoJson::default();
        let mut error: Option<IngestError> = None;
        self.db.rows(&t, &mut |row| {
            let Some(blob) = row.values.get(gi).and_then(SqlValue::as_bytes) else {
                return true;
            };
            let g = match geometry_blob(blob) {
                Ok(g) => g,
                Err(e) => {
                    error = Some(e);
                    return false;
                }
            };
            let Some(geometry) = g.geometry else {
                return true;
            };
            let properties: Vec<(String, Value)> = t
                .columns
                .iter()
                .zip(&row.values)
                .enumerate()
                .filter(|&(i, _)| i != gi && Some(i) != t.rowid_column)
                .filter_map(|(_, (c, v))| {
                    let v = match v {
                        SqlValue::Int(i) => Value::Number(*i as f64),
                        SqlValue::Real(r) => Value::Number(*r),
                        SqlValue::Text(s) => Value::String(s.clone()),
                        SqlValue::Null | SqlValue::Blob(_) => return None,
                    };
                    Some((c.name.clone(), v))
                })
                .collect();
            for geometry in geometry.to_geometries(crs) {
                out.features.push(GeoFeature {
                    id: u64::try_from(row.rowid).ok(),
                    geometry,
                    properties: properties.clone(),
                });
            }
            true
        })?;
        match error {
            Some(e) => Err(e),
            None => Ok(out),
        }
    }
}

/// A GeoPackage's tile pyramid served as map tiles, read on the worker
/// pool.
pub struct GpkgTiles<S> {
    package: Arc<GeoPackage<S>>,
    table: Arc<Table>,
    set: Arc<TileMatrixSet>,
}

impl<S> std::fmt::Debug for GpkgTiles<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GpkgTiles")
            .field("table", &self.set.table)
            .finish_non_exhaustive()
    }
}

impl<S: ByteSource + Send + Sync + 'static> GpkgTiles<S> {
    /// Tile table `table` of `package`.
    ///
    /// # Errors
    ///
    /// No such table, or a pyramid that is not on the Web Mercator grid.
    pub fn new(package: Arc<GeoPackage<S>>, table: &str) -> IngestResult<Self> {
        let set = package.tile_matrix_set(table)?;
        if set.zooms().is_none() {
            return Err(unsupported("a tile pyramid off the Web Mercator grid"));
        }
        let t = package.db.table(table)?;
        Ok(Self {
            package,
            table: Arc::new(t),
            set: Arc::new(set),
        })
    }

    /// The map zooms the pyramid serves.
    pub fn zooms(&self) -> (u8, u8) {
        self.set.zooms().unwrap_or((0, 0))
    }
}

impl<S: ByteSource + Send + Sync + 'static> TileSource for GpkgTiles<S> {
    fn request(&self, tile: TileId) -> TileReply {
        let Some((zoom, col, row)) = self.set.locate(tile) else {
            return Box::pin(viso_services::Reply::ready(Ok(None)));
        };
        let package = Arc::clone(&self.package);
        let table = Arc::clone(&self.table);
        let (reply, _) = crate::load::off_loop(move || {
            package
                .tile(&table, zoom, col, row)
                .map_err(|e| viso_services::ServiceError::Failed(format!("GeoPackage: {e}")))
        });
        Box::pin(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geojson::Geometry;
    use crate::ingest::wkb::Coord;

    fn fixture() -> Vec<u8> {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/small.gpkg"
        ))
        .unwrap()
    }

    #[test]
    fn a_geometry_blob_reads_its_header_and_wkb() {
        let mut b = b"GP\0\x03".to_vec();
        b.extend(4326i32.to_le_bytes());
        for v in [1.0f64, 2.0, 3.0, 4.0] {
            b.extend(v.to_le_bytes());
        }
        b.extend(wkb::write::wkb(
            &Wkb::Point(Some(Coord::xy(1.5, 3.5))),
            false,
        ));
        let g = geometry_blob(&b).unwrap();
        assert_eq!(g.srs_id, 4326);
        assert_eq!(g.envelope, Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(g.geometry, Some(Wkb::Point(Some(Coord::xy(1.5, 3.5)))));
        let mut empty = b"GP\0\x11".to_vec();
        empty.extend(0i32.to_le_bytes());
        assert_eq!(geometry_blob(&empty).unwrap().geometry, None);
        assert!(geometry_blob(b"XX\0\x01\0\0\0\0").is_err());
    }

    #[test]
    fn a_real_package_lists_its_tables_tiles_and_features() {
        let bytes = fixture();
        let gp = GeoPackage::open(bytes.as_slice()).unwrap();
        let contents = gp.contents().unwrap();
        let kinds: Vec<(&str, &str)> = contents
            .iter()
            .map(|c| (c.table.as_str(), c.data_type.as_str()))
            .collect();
        assert!(kinds.contains(&("tiles", "tiles")), "{kinds:?}");
        assert!(kinds.contains(&("places", "features")), "{kinds:?}");

        let set = gp.tile_matrix_set("tiles").unwrap();
        assert_eq!(set.crs, Crs::WebMercator);
        assert_eq!(set.zooms(), Some((0, 3)));
        let table = gp.db.table("tiles").unwrap();
        for (z, x, y) in [(0u8, 0u32, 0u32), (2, 1, 3), (3, 7, 0), (3, 5, 6)] {
            let (zoom, col, row) = set.locate(TileId::new(z, x, y)).unwrap();
            let data = gp.tile(&table, zoom, col, row).unwrap().unwrap();
            // Each tile's bytes name it.
            assert_eq!(data, format!("tile {z}/{x}/{y}").into_bytes());
        }
        assert_eq!(set.locate(TileId::new(5, 0, 0)), None);

        let features = gp.features("places").unwrap();
        assert_eq!(features.features.len(), 120);
        let first = &features.features[0];
        assert_eq!(first.id, Some(1));
        assert!(
            first
                .properties
                .iter()
                .any(|(k, v)| k == "name" && *v == Value::String("place 1".into()))
        );
        let lines = features
            .features
            .iter()
            .filter(|f| matches!(f.geometry, Geometry::Lines(_)))
            .count();
        let polys = features
            .features
            .iter()
            .filter(|f| matches!(f.geometry, Geometry::Polygons(_)))
            .count();
        assert_eq!((lines, polys), (40, 40));
        let Geometry::Points(p) = &features.features[3].geometry else {
            panic!("{:?}", features.features[3].geometry)
        };
        assert!((p[0].lon - 13.03).abs() < 1e-9 && (p[0].lat - 52.03).abs() < 1e-9);
    }

    #[test]
    fn a_package_serves_map_tiles() {
        let bytes: Arc<[u8]> = fixture().into();
        let gp = Arc::new(GeoPackage::open(bytes).unwrap());
        let tiles = GpkgTiles::new(gp, "tiles").unwrap();
        assert_eq!(tiles.zooms(), (0, 3));
        let mut reply = tiles.request(TileId::new(1, 1, 0));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let got = loop {
            if let std::task::Poll::Ready(r) = reply.as_mut().poll(&mut cx) {
                break r;
            }
            viso_ui::work::run_inline(std::time::Duration::from_millis(5));
        };
        assert_eq!(got.unwrap(), Some(b"tile 1/1/0".to_vec()));
    }
}
