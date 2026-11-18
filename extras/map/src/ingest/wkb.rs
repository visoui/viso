//! Well-Known Binary geometry, ISO and extended (EWKB): points, line
//! strings, polygons, their multi kinds and collections, in 2D, with Z,
//! with M or both, in either byte order, with or without an SRID.

use super::{Crs, IngestResult, malformed, unsupported};
use crate::geo::LngLat;
use crate::geojson::Geometry;

/// A point with its optional elevation and measure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coord {
    pub x: f64,
    pub y: f64,
    pub z: Option<f64>,
    pub m: Option<f64>,
}

impl Coord {
    /// The 2D point `(x, y)`.
    pub const fn xy(x: f64, y: f64) -> Self {
        Self {
            x,
            y,
            z: None,
            m: None,
        }
    }
}

/// A geometry as WKB holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum Wkb {
    /// `None` for the empty point.
    Point(Option<Coord>),
    LineString(Vec<Coord>),
    /// The outer ring, then the holes.
    Polygon(Vec<Vec<Coord>>),
    MultiPoint(Vec<Coord>),
    MultiLineString(Vec<Vec<Coord>>),
    MultiPolygon(Vec<Vec<Vec<Coord>>>),
    Collection(Vec<Wkb>),
}

/// A geometry read, and the SRID an EWKB gave it.
#[derive(Debug, Clone, PartialEq)]
pub struct Read {
    pub geometry: Wkb,
    pub srid: Option<u32>,
}

/// The most a collection nests.
const MAX_DEPTH: u32 = 32;

struct Cursor<'a> {
    b: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> IngestResult<&[u8]> {
        let s = self
            .b
            .get(self.at..self.at + n)
            .ok_or_else(|| malformed("WKB cut short"))?;
        self.at += n;
        Ok(s)
    }

    fn u32(&mut self, le: bool) -> IngestResult<u32> {
        let b: [u8; 4] = self.take(4)?.try_into().expect("four bytes");
        Ok(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    fn f64(&mut self, le: bool) -> IngestResult<f64> {
        let b: [u8; 8] = self.take(8)?.try_into().expect("eight bytes");
        Ok(if le {
            f64::from_le_bytes(b)
        } else {
            f64::from_be_bytes(b)
        })
    }

    /// A count of items at least `min` bytes each: no more than the bytes
    /// left could hold.
    fn count(&mut self, le: bool, min: usize) -> IngestResult<usize> {
        let n = self.u32(le)? as usize;
        if n.saturating_mul(min) > self.b.len() - self.at {
            return Err(malformed("a WKB count past its bytes"));
        }
        Ok(n)
    }
}

/// The dimensions a geometry's points carry.
#[derive(Clone, Copy)]
struct Dims {
    z: bool,
    m: bool,
}

impl Dims {
    fn size(self) -> usize {
        8 * (2 + usize::from(self.z) + usize::from(self.m))
    }
}

/// The geometry `bytes` hold, and the SRID an EWKB header gives.
///
/// # Errors
///
/// Bytes cut short, or a geometry kind this reader does not read (curves,
/// surfaces).
pub fn read(bytes: &[u8]) -> IngestResult<Read> {
    let mut c = Cursor { b: bytes, at: 0 };
    let mut srid = None;
    let geometry = geometry(&mut c, &mut srid, 0)?;
    Ok(Read { geometry, srid })
}

fn geometry(c: &mut Cursor<'_>, srid: &mut Option<u32>, depth: u32) -> IngestResult<Wkb> {
    if depth > MAX_DEPTH {
        return Err(malformed("WKB collections nest too deep"));
    }
    let le = match c.take(1)?[0] {
        0 => false,
        1 => true,
        _ => return Err(malformed("a WKB byte order that is neither")),
    };
    let raw = c.u32(le)?;
    // EWKB's flags in the high bits, ISO's dimensions in the thousands.
    let mut dims = Dims {
        z: raw & 0x8000_0000 != 0,
        m: raw & 0x4000_0000 != 0,
    };
    if raw & 0x2000_0000 != 0 {
        let s = c.u32(le)?;
        srid.get_or_insert(s);
    }
    let code = raw & 0x0fff_ffff;
    let (base, iso) = (code % 1000, code / 1000);
    match iso {
        0 => {}
        1 => dims.z = true,
        2 => dims.m = true,
        3 => (dims.z, dims.m) = (true, true),
        _ => return Err(unsupported(format!("WKB type {code}"))),
    }
    let point = |c: &mut Cursor<'_>| -> IngestResult<Coord> {
        let x = c.f64(le)?;
        let y = c.f64(le)?;
        let z = if dims.z { Some(c.f64(le)?) } else { None };
        let m = if dims.m { Some(c.f64(le)?) } else { None };
        Ok(Coord { x, y, z, m })
    };
    let points = |c: &mut Cursor<'_>| -> IngestResult<Vec<Coord>> {
        let n = c.count(le, dims.size())?;
        (0..n).map(|_| point(c)).collect()
    };
    let rings = |c: &mut Cursor<'_>| -> IngestResult<Vec<Vec<Coord>>> {
        let n = c.count(le, 4)?;
        (0..n).map(|_| points(c)).collect()
    };
    Ok(match base {
        1 => {
            let p = point(c)?;
            Wkb::Point((!(p.x.is_nan() && p.y.is_nan())).then_some(p))
        }
        2 => Wkb::LineString(points(c)?),
        3 => Wkb::Polygon(rings(c)?),
        4..=7 => {
            let n = c.count(le, 5)?;
            let parts = (0..n)
                .map(|_| geometry(c, srid, depth + 1))
                .collect::<IngestResult<Vec<_>>>()?;
            match base {
                4 => {
                    let mut v = Vec::with_capacity(parts.len());
                    for g in parts {
                        match g {
                            Wkb::Point(Some(p)) => v.push(p),
                            Wkb::Point(None) => {}
                            _ => return Err(malformed("a multipoint of other kinds")),
                        }
                    }
                    Wkb::MultiPoint(v)
                }
                5 => Wkb::MultiLineString(
                    parts
                        .into_iter()
                        .map(|g| match g {
                            Wkb::LineString(l) => Ok(l),
                            _ => Err(malformed("a multilinestring of other kinds")),
                        })
                        .collect::<IngestResult<_>>()?,
                ),
                6 => Wkb::MultiPolygon(
                    parts
                        .into_iter()
                        .map(|g| match g {
                            Wkb::Polygon(p) => Ok(p),
                            _ => Err(malformed("a multipolygon of other kinds")),
                        })
                        .collect::<IngestResult<_>>()?,
                ),
                _ => Wkb::Collection(parts),
            }
        }
        other => return Err(unsupported(format!("WKB geometry kind {other}"))),
    })
}

impl Wkb {
    /// The geometry as the map draws it, its points placed from `crs`:
    /// one [`Geometry`] per kind it holds (a collection may hold several),
    /// heights and measures left out. Empty parts are dropped.
    pub fn to_geometries(&self, crs: Crs) -> Vec<Geometry> {
        let mut points = Vec::new();
        let mut lines = Vec::new();
        let mut polygons = Vec::new();
        self.gather(crs, &mut points, &mut lines, &mut polygons);
        let mut out = Vec::new();
        if !points.is_empty() {
            out.push(Geometry::Points(points));
        }
        if !lines.is_empty() {
            out.push(Geometry::Lines(lines));
        }
        if !polygons.is_empty() {
            out.push(Geometry::Polygons(polygons));
        }
        out
    }

    fn gather(
        &self,
        crs: Crs,
        points: &mut Vec<LngLat>,
        lines: &mut Vec<Vec<LngLat>>,
        polygons: &mut Vec<Vec<Vec<LngLat>>>,
    ) {
        let place = |c: &Coord| crs.to_lng_lat(c.x, c.y);
        let line = |l: &[Coord]| -> Option<Vec<LngLat>> {
            let v: Option<Vec<LngLat>> = l.iter().map(place).collect();
            v.filter(|v| v.len() >= 2)
        };
        let polygon = |p: &[Vec<Coord>]| -> Option<Vec<Vec<LngLat>>> {
            let rings: Vec<Vec<LngLat>> = p
                .iter()
                .filter_map(|r| r.iter().map(place).collect::<Option<Vec<_>>>())
                .filter(|r| r.len() >= 3)
                .collect();
            (!rings.is_empty()).then_some(rings)
        };
        match self {
            Self::Point(p) => points.extend(p.as_ref().and_then(place)),
            Self::MultiPoint(ps) => points.extend(ps.iter().filter_map(place)),
            Self::LineString(l) => lines.extend(line(l)),
            Self::MultiLineString(ls) => lines.extend(ls.iter().filter_map(|l| line(l))),
            Self::Polygon(p) => polygons.extend(polygon(p)),
            Self::MultiPolygon(ps) => polygons.extend(ps.iter().filter_map(|p| polygon(p))),
            Self::Collection(parts) => {
                for g in parts {
                    g.gather(crs, points, lines, polygons);
                }
            }
        }
    }
}

/// Writing WKB, for tests and fixtures: ISO codes, the given byte order.
#[cfg(test)]
pub mod write {
    use super::*;

    pub fn wkb(g: &Wkb, le: bool) -> Vec<u8> {
        let mut out = Vec::new();
        put(&mut out, g, le);
        out
    }

    fn dims(c: &[&Coord]) -> u32 {
        let z = c.iter().any(|c| c.z.is_some());
        let m = c.iter().any(|c| c.m.is_some());
        match (z, m) {
            (false, false) => 0,
            (true, false) => 1000,
            (false, true) => 2000,
            (true, true) => 3000,
        }
    }

    fn coords(g: &Wkb) -> Vec<&Coord> {
        match g {
            Wkb::Point(p) => p.iter().collect(),
            Wkb::LineString(l) | Wkb::MultiPoint(l) => l.iter().collect(),
            Wkb::Polygon(p) | Wkb::MultiLineString(p) => p.iter().flatten().collect(),
            Wkb::MultiPolygon(p) => p.iter().flatten().flatten().collect(),
            Wkb::Collection(_) => Vec::new(),
        }
    }

    fn put(out: &mut Vec<u8>, g: &Wkb, le: bool) {
        let u32b = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let f64b = |v: f64| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let d = dims(&coords(g));
        let pt = |out: &mut Vec<u8>, c: &Coord| {
            out.extend(f64b(c.x));
            out.extend(f64b(c.y));
            if d % 2000 == 1000 || d == 3000 {
                out.extend(f64b(c.z.unwrap_or(0.0)));
            }
            if d >= 2000 {
                out.extend(f64b(c.m.unwrap_or(0.0)));
            }
        };
        out.push(u8::from(le));
        let code = |k: u32| u32b(k + d);
        match g {
            Wkb::Point(p) => {
                out.extend(code(1));
                pt(out, &p.unwrap_or(Coord::xy(f64::NAN, f64::NAN)));
            }
            Wkb::LineString(l) => {
                out.extend(code(2));
                out.extend(u32b(l.len() as u32));
                l.iter().for_each(|c| pt(out, c));
            }
            Wkb::Polygon(p) => {
                out.extend(code(3));
                out.extend(u32b(p.len() as u32));
                for r in p {
                    out.extend(u32b(r.len() as u32));
                    r.iter().for_each(|c| pt(out, c));
                }
            }
            Wkb::MultiPoint(ps) => {
                out.extend(code(4));
                out.extend(u32b(ps.len() as u32));
                ps.iter().for_each(|p| put(out, &Wkb::Point(Some(*p)), le));
            }
            Wkb::MultiLineString(ls) => {
                out.extend(code(5));
                out.extend(u32b(ls.len() as u32));
                ls.iter()
                    .for_each(|l| put(out, &Wkb::LineString(l.clone()), le));
            }
            Wkb::MultiPolygon(ps) => {
                out.extend(code(6));
                out.extend(u32b(ps.len() as u32));
                ps.iter()
                    .for_each(|p| put(out, &Wkb::Polygon(p.clone()), le));
            }
            Wkb::Collection(gs) => {
                out.extend(u32b(7));
                out.extend(u32b(gs.len() as u32));
                gs.iter().for_each(|g| put(out, g, le));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::write::wkb;
    use super::*;

    fn c(x: f64, y: f64) -> Coord {
        Coord::xy(x, y)
    }

    fn zm(x: f64, y: f64, z: f64, m: f64) -> Coord {
        Coord {
            x,
            y,
            z: Some(z),
            m: Some(m),
        }
    }

    #[test]
    fn every_kind_round_trips_in_both_byte_orders() {
        let square = vec![
            c(0.0, 0.0),
            c(4.0, 0.0),
            c(4.0, 4.0),
            c(0.0, 4.0),
            c(0.0, 0.0),
        ];
        let hole = vec![c(1.0, 1.0), c(2.0, 1.0), c(2.0, 2.0), c(1.0, 1.0)];
        let kinds = [
            Wkb::Point(Some(c(1.5, -2.0))),
            Wkb::Point(None),
            Wkb::LineString(vec![c(0.0, 0.0), c(1.0, 1.0)]),
            Wkb::Polygon(vec![square.clone(), hole.clone()]),
            Wkb::MultiPoint(vec![c(1.0, 2.0), c(3.0, 4.0)]),
            Wkb::MultiLineString(vec![
                vec![c(0.0, 0.0), c(1.0, 0.0)],
                vec![c(5.0, 5.0), c(6.0, 6.0)],
            ]),
            Wkb::MultiPolygon(vec![vec![square.clone()], vec![square.clone(), hole]]),
            Wkb::Collection(vec![
                Wkb::Point(Some(c(9.0, 9.0))),
                Wkb::Collection(vec![Wkb::LineString(vec![c(0.0, 0.0), c(2.0, 2.0)])]),
            ]),
            Wkb::LineString(vec![zm(1.0, 2.0, 3.0, 4.0), zm(5.0, 6.0, 7.0, 8.0)]),
            Wkb::Point(Some(Coord {
                x: 1.0,
                y: 2.0,
                z: Some(30.0),
                m: None,
            })),
            Wkb::Point(Some(Coord {
                x: 1.0,
                y: 2.0,
                z: None,
                m: Some(0.5),
            })),
        ];
        for g in &kinds {
            for le in [true, false] {
                let r = read(&wkb(g, le)).unwrap();
                assert_eq!(&r.geometry, g, "le {le}");
                assert_eq!(r.srid, None);
            }
        }
    }

    #[test]
    fn ewkb_carries_its_flags_and_srid() {
        // POINT Z with SRID 4326, little-endian EWKB.
        let mut b = vec![1u8];
        b.extend((1u32 | 0x8000_0000 | 0x2000_0000).to_le_bytes());
        b.extend(4326u32.to_le_bytes());
        for v in [13.4f64, 52.5, 34.0] {
            b.extend(v.to_le_bytes());
        }
        let r = read(&b).unwrap();
        assert_eq!(r.srid, Some(4326));
        assert_eq!(
            r.geometry,
            Wkb::Point(Some(Coord {
                x: 13.4,
                y: 52.5,
                z: Some(34.0),
                m: None
            }))
        );
        // Cut short, a bad order, a curve, and a count past the bytes.
        assert!(read(&b[..20]).is_err());
        assert!(read(&[2, 0, 0, 0, 1]).is_err());
        assert!(read(&[1, 8, 0, 0, 0]).is_err());
        let mut huge = vec![1u8];
        huge.extend(2u32.to_le_bytes());
        huge.extend(u32::MAX.to_le_bytes());
        assert!(read(&huge).is_err());
    }

    #[test]
    fn geometries_place_their_points_by_kind() {
        let g = Wkb::Collection(vec![
            Wkb::Point(Some(c(0.0, 0.0))),
            Wkb::MultiLineString(vec![vec![c(0.0, 0.0), c(20037508.342789244, 0.0)]]),
            Wkb::Polygon(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0)]]),
            Wkb::LineString(vec![c(1.0, 1.0)]),
        ]);
        let out = g.to_geometries(Crs::WebMercator);
        assert_eq!(out.len(), 3);
        let Geometry::Lines(l) = &out[1] else {
            panic!()
        };
        assert!((l[0][1].lon - 180.0).abs() < 1e-9);
        assert!(
            Wkb::Point(Some(c(1.0, 1.0)))
                .to_geometries(Crs::Other(32633))
                .is_empty()
        );
    }
}
