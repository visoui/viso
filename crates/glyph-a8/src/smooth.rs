//! Font smoothing: the outline dilation macOS applies to the text it smooths.
//!
//! macOS draws its text heavier than the bare outline: with font smoothing on
//! (the system default) every glyph is grown by a radius that rises with the
//! ink's luminance and the device size, so light text on a dark ground does
//! not thin out. Each line and each x- and y-monotonic curve piece of the
//! outline moves by the signs of its direction — sides out by the radius, the
//! top up by twice it, the bottom not at all — and straight bevels join the
//! moved pieces. The glyph keeps its baseline and grows up and sideways.
//!
//! Coordinates here are device pixels, y up, pen at the origin. A hinted
//! outline is collected and drawn by the same code, its points already fitted
//! to the grid.

use ab_glyph_rasterizer::{Rasterizer, point};
use ttf_parser::{GlyphId, OutlineBuilder};

use crate::CoverageBitmap;
use crate::raster::{MARGIN, box_size, open_face};

/// [`crate::rasterize_coverage_phased`] of the outline grown by `radius`
/// device pixels the way font smoothing grows it. A radius of zero is the
/// bare outline, pixel for pixel.
pub fn rasterize_coverage_smoothed(
    sfnt: &[u8],
    index: u32,
    variations: &[([u8; 4], f32)],
    glyph: u16,
    px_per_em: f32,
    x_offset: f32,
    radius: f32,
) -> Option<CoverageBitmap> {
    if radius <= 0.0 {
        return crate::rasterize_coverage_phased(
            sfnt, index, variations, glyph, px_per_em, x_offset,
        );
    }
    let face = open_face(sfnt, index, variations)?;
    let mut outline = Outline::new(px_per_em / f32::from(face.units_per_em()), x_offset);
    if face.outline_glyph(GlyphId(glyph), &mut outline).is_none() {
        return Some(CoverageBitmap::empty(0.0, 0.0));
    }
    outline.rasterize(radius)
}

/// A device-pixel point, y up.
type P = [f32; 2];

/// One piece of a contour, by its end point.
#[derive(Clone, Copy, Debug)]
enum Piece {
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
}

impl Piece {
    fn end(self) -> P {
        match self {
            Piece::Line(p) | Piece::Quad(_, p) | Piece::Cubic(_, _, p) => p,
        }
    }

    /// The piece walked back to `start`, the point it began at.
    fn reversed(self, start: P) -> Piece {
        match self {
            Piece::Line(_) => Piece::Line(start),
            Piece::Quad(c, _) => Piece::Quad(c, start),
            Piece::Cubic(c0, c1, _) => Piece::Cubic(c1, c0, start),
        }
    }
}

/// A glyph outline in device pixels, every contour closed.
#[derive(Default)]
pub(crate) struct Outline {
    /// Design units to device pixels.
    scale: f32,
    x_offset: f32,
    pieces: Vec<Piece>,
    /// Each contour's start and the end of its pieces in `pieces`.
    contours: Vec<(P, usize)>,
    /// The open contour's start and current point.
    start: P,
    at: P,
    open: bool,
}

impl Outline {
    /// An outline read in units `scale` device pixels across, its pen
    /// `x_offset` device pixels right of the grid.
    pub(crate) fn new(scale: f32, x_offset: f32) -> Self {
        Self {
            scale,
            x_offset,
            ..Self::default()
        }
    }

    /// The coverage of the outline grown by `radius` device pixels, on a box
    /// of whole pixels: `None` when the box is too large to rasterize.
    pub(crate) fn rasterize(mut self, radius: f32) -> Option<CoverageBitmap> {
        self.finish();
        let mut bounds = Bounds::default();
        self.walk(radius, &mut bounds);
        let Some([x_min, y_min, x_max, y_max]) = bounds.0 else {
            return Some(CoverageBitmap::empty(0.0, 0.0));
        };
        let (left, right) = (x_min.floor(), x_max.ceil());
        let (top, bottom) = (y_max.ceil(), y_min.floor());
        let (width, height) = box_size(left, right, top, bottom)?;
        if width == 0 || height == 0 {
            return Some(CoverageBitmap::empty(left, top));
        }

        // Drawn a pixel in from every edge of a grid a pixel bigger all
        // round, as the bare outline is, and cut back out.
        let (grid_w, grid_h) = (width + 2 * MARGIN, height + 2 * MARGIN);
        let mut rasterizer = Rasterizer::new(grid_w as usize, grid_h as usize);
        let margin = MARGIN as f32;
        self.walk(
            radius,
            &mut Raster {
                rasterizer: &mut rasterizer,
                origin: [left - margin, top + margin],
                last: point(0.0, 0.0),
            },
        );
        let mut coverage = vec![0u8; (width * height) as usize];
        rasterizer.for_each_pixel_2d(|x, y, cov| {
            let (Some(x), Some(y)) = (x.checked_sub(MARGIN), y.checked_sub(MARGIN)) else {
                return;
            };
            if x < width && y < height {
                coverage[(y * width + x) as usize] = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        });
        Some(CoverageBitmap {
            width,
            height,
            left,
            top,
            coverage,
        })
    }

    /// Walks the outline grown by `radius` into `sink`, or as it is when the
    /// radius is zero.
    fn walk(&self, radius: f32, sink: &mut impl Sink) {
        if radius > 0.0 {
            self.dilate(radius, sink);
        } else {
            self.trace(sink);
        }
    }

    /// Walks the outline as it is into `sink`.
    fn trace(&self, sink: &mut impl Sink) {
        let mut from = 0;
        for &(start, end) in &self.contours {
            sink.start(start);
            for &piece in &self.pieces[from..end] {
                match piece {
                    Piece::Line(p) => sink.line(p),
                    Piece::Quad(c, p) => sink.quad(c, p),
                    Piece::Cubic(c0, c1, p) => sink.cubic(c0, c1, p),
                }
            }
            from = end;
        }
    }

    fn map(&self, x: f32, y: f32) -> P {
        [x * self.scale + self.x_offset, y * self.scale]
    }

    fn push(&mut self, piece: Piece) {
        if !self.open {
            self.open = true;
            self.start = self.at;
        }
        self.pieces.push(piece);
        self.at = piece.end();
    }

    /// Ends the open contour with a line back to its start.
    fn close_contour(&mut self) {
        if !self.open {
            return;
        }
        if self.at != self.start {
            self.pieces.push(Piece::Line(self.start));
        }
        self.contours.push((self.start, self.pieces.len()));
        self.at = self.start;
        self.open = false;
    }

    /// Closes the last contour and turns the whole glyph to positive signed
    /// area, every contour reversed together so holes keep winding against
    /// the contours around them.
    fn finish(&mut self) {
        self.close_contour();
        let mut area = 0.0;
        let mut from = 0;
        for &(start, end) in &self.contours {
            let mut a = start;
            for &piece in &self.pieces[from..end] {
                area += twice_area(a, piece);
                a = piece.end();
            }
            from = end;
        }
        if area >= 0.0 {
            return;
        }
        let mut from = 0;
        for &(start, end) in &self.contours {
            let pieces = &mut self.pieces[from..end];
            // Each piece starts where the one before ends.
            let mut at = start;
            for piece in pieces.iter_mut() {
                let end = piece.end();
                *piece = piece.reversed(at);
                at = end;
            }
            pieces.reverse();
            from = end;
        }
    }

    /// Walks the outline grown by `radius` into `sink`.
    fn dilate(&self, radius: f32, sink: &mut impl Sink) {
        let mut from = 0;
        for &(start, end) in &self.contours {
            let mut walk = Dilate {
                sink: &mut *sink,
                radius,
                at: start,
                first: None,
            };
            for &piece in &self.pieces[from..end] {
                walk.piece(piece);
            }
            if let Some(first) = walk.first {
                walk.sink.line(first);
            }
            from = end;
        }
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close_contour();
        self.at = self.map(x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.map(x, y);
        self.push(Piece::Line(p));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, p) = (self.map(x1, y1), self.map(x, y));
        self.push(Piece::Quad(c, p));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c0, c1, p) = (self.map(x1, y1), self.map(x2, y2), self.map(x, y));
        self.push(Piece::Cubic(c0, c1, p));
    }

    fn close(&mut self) {
        self.close_contour();
    }
}

#[cfg(feature = "hint")]
impl skrifa::PathSink for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        OutlineBuilder::move_to(self, x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        OutlineBuilder::line_to(self, x, y);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        OutlineBuilder::quad_to(self, cx0, cy0, x, y);
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        OutlineBuilder::curve_to(self, cx0, cy0, cx1, cy1, x, y);
    }

    fn close(&mut self) {
        OutlineBuilder::close(self);
    }
}

/// Twice the signed area a piece from `a` sweeps about the origin.
fn twice_area(a: P, piece: Piece) -> f32 {
    let cross = |p: P, q: P| p[0] * q[1] - p[1] * q[0];
    match piece {
        Piece::Line(b) => cross(a, b),
        // The chord plus two thirds of the control triangle.
        Piece::Quad(c, b) => cross(a, b) + 2.0 / 3.0 * (cross(a, c) + cross(c, b) + cross(b, a)),
        // The exact integral of x dy − y dx over the cubic.
        Piece::Cubic(c0, c1, b) => {
            let k = [
                [a[0], a[1]],
                [3.0 * (c0[0] - a[0]), 3.0 * (c0[1] - a[1])],
                [
                    3.0 * (a[0] - 2.0 * c0[0] + c1[0]),
                    3.0 * (a[1] - 2.0 * c0[1] + c1[1]),
                ],
                [
                    b[0] - a[0] + 3.0 * (c0[0] - c1[0]),
                    b[1] - a[1] + 3.0 * (c0[1] - c1[1]),
                ],
            ];
            let mut sum = 0.0;
            for (i, ki) in k.iter().enumerate() {
                for (j, kj) in k.iter().enumerate().skip(1) {
                    sum += (ki[0] * kj[1] - ki[1] * kj[0]) * j as f32 / (i + j) as f32;
                }
            }
            sum
        }
    }
}

/// Where a grown outline is drawn.
trait Sink {
    fn start(&mut self, p: P);
    fn line(&mut self, p: P);
    fn quad(&mut self, c: P, p: P);
    fn cubic(&mut self, c0: P, c1: P, p: P);
}

/// One contour being grown: each monotonic piece moved by the signs of its
/// direction, joined to the one before by a straight bevel.
struct Dilate<'a, S> {
    sink: &'a mut S,
    radius: f32,
    /// Where the next piece starts, unmoved.
    at: P,
    /// The moved start of the contour's first piece, once it has one.
    first: Option<P>,
}

impl<S: Sink> Dilate<'_, S> {
    fn piece(&mut self, piece: Piece) {
        let a = self.at;
        match piece {
            Piece::Line(b) => self.part(b, Part::Line),
            Piece::Quad(c, b) => {
                for [p0, p1, p2] in monotonic_quad([a, c, b]) {
                    self.at = p0;
                    self.part(p2, Part::Quad(p1));
                }
            }
            Piece::Cubic(c0, c1, b) => {
                for [p0, p1, p2, p3] in monotonic_cubic([a, c0, c1, b]) {
                    self.at = p0;
                    self.part(p3, Part::Cubic(p1, p2));
                }
            }
        }
        self.at = piece.end();
    }

    /// One monotonic part from `self.at` to `to`.
    fn part(&mut self, to: P, part: Part) {
        let from = self.at;
        let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let sign = |v: f32| {
            if v > 0.0 {
                1.0
            } else if v < 0.0 {
                -1.0
            } else {
                0.0
            }
        };
        let r = self.radius;
        let shift = [sign(dy) * r, r - sign(dx) * r];
        let moved = |p: P| [p[0] + shift[0], p[1] + shift[1]];
        let start = moved(from);
        match self.first {
            None => {
                self.first = Some(start);
                self.sink.start(start);
            }
            Some(_) => self.sink.line(start),
        }
        match part {
            Part::Line => self.sink.line(moved(to)),
            Part::Quad(c) => self.sink.quad(moved(c), moved(to)),
            Part::Cubic(c0, c1) => self.sink.cubic(moved(c0), moved(c1), moved(to)),
        }
        self.at = to;
    }
}

/// A monotonic part's controls.
#[derive(Clone, Copy)]
enum Part {
    Line,
    Quad(P),
    Cubic(P, P),
}

fn lerp(a: P, b: P, t: f32) -> P {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}

/// Parameters strictly inside a curve, past which splitting is noise.
fn inside(t: f32) -> bool {
    t > 1e-5 && t < 1.0 - 1e-5
}

/// The quadratic split where it turns in x, then each part where it turns
/// in y.
fn monotonic_quad(q: [P; 3]) -> impl Iterator<Item = [P; 3]> {
    fn split(q: [P; 3], axis: usize) -> ([P; 3], Option<[P; 3]>) {
        let d = q[0][axis] - 2.0 * q[1][axis] + q[2][axis];
        let t = if d != 0.0 {
            (q[0][axis] - q[1][axis]) / d
        } else {
            -1.0
        };
        if !inside(t) {
            return (q, None);
        }
        let (a, b) = (lerp(q[0], q[1], t), lerp(q[1], q[2], t));
        let m = lerp(a, b, t);
        ([q[0], a, m], Some([m, b, q[2]]))
    }
    let (first, second) = split(q, 0);
    [Some(first), second]
        .into_iter()
        .flatten()
        .flat_map(|part| {
            let (a, b) = split(part, 1);
            [Some(a), b]
        })
        .flatten()
}

/// The cubic split where it turns in x, then each part where it turns in y.
fn monotonic_cubic(c: [P; 4]) -> impl Iterator<Item = [P; 4]> {
    split_cubic(c, 0)
        .into_iter()
        .flatten()
        .flat_map(|part| split_cubic(part, 1))
        .flatten()
}

/// `c` cut at the parameters it turns at along `axis`: at most three parts.
fn split_cubic(c: [P; 4], axis: usize) -> [Option<[P; 4]>; 3] {
    let [p0, p1, p2, p3] = c.map(|p| p[axis]);
    // B'(t) / 3 = a t² + b t + k.
    let a = p3 - p0 + 3.0 * (p1 - p2);
    let b = 2.0 * (p0 - 2.0 * p1 + p2);
    let k = p1 - p0;
    let mut roots = [2.0f32; 2];
    if a.abs() < 1e-6 {
        if b != 0.0 {
            roots[0] = -k / b;
        }
    } else {
        let disc = b * b - 4.0 * a * k;
        if disc >= 0.0 {
            let s = disc.sqrt();
            // The root that does not cancel, then the other from the product.
            let q = -0.5 * (b + if b < 0.0 { -s } else { s });
            roots = [q / a, if q != 0.0 { k / q } else { 2.0 }];
        }
    }
    roots.sort_by(f32::total_cmp);
    let mut out = [None; 3];
    let mut rest = c;
    let mut done = 0.0;
    let mut n = 0;
    for t in roots.into_iter().filter(|&t| inside(t)) {
        // The root on what is left of the curve.
        let u = (t - done) / (1.0 - done);
        if !inside(u) {
            continue;
        }
        let (head, tail) = cut(rest, u);
        out[n] = Some(head);
        n += 1;
        rest = tail;
        done = t;
    }
    out[n] = Some(rest);
    out
}

/// De Casteljau's cut of `c` at `t`.
fn cut(c: [P; 4], t: f32) -> ([P; 4], [P; 4]) {
    let (a, b, d) = (
        lerp(c[0], c[1], t),
        lerp(c[1], c[2], t),
        lerp(c[2], c[3], t),
    );
    let (e, f) = (lerp(a, b, t), lerp(b, d, t));
    let m = lerp(e, f, t);
    ([c[0], a, e, m], [m, f, d, c[3]])
}

/// The box around every point a grown outline draws through.
#[derive(Default)]
struct Bounds(Option<[f32; 4]>);

impl Bounds {
    fn add(&mut self, [x, y]: P) {
        match &mut self.0 {
            Some([x0, y0, x1, y1]) => {
                *x0 = x0.min(x);
                *y0 = y0.min(y);
                *x1 = x1.max(x);
                *y1 = y1.max(y);
            }
            none => *none = Some([x, y, x, y]),
        }
    }
}

impl Sink for Bounds {
    fn start(&mut self, p: P) {
        self.add(p);
    }

    fn line(&mut self, p: P) {
        self.add(p);
    }

    fn quad(&mut self, c: P, p: P) {
        self.add(c);
        self.add(p);
    }

    fn cubic(&mut self, c0: P, c1: P, p: P) {
        self.add(c0);
        self.add(c1);
        self.add(p);
    }
}

/// Draws a grown outline into the rasterizer's y-down grid.
struct Raster<'a> {
    rasterizer: &'a mut Rasterizer,
    /// The device point drawn at the grid's top-left corner.
    origin: P,
    last: ab_glyph_rasterizer::Point,
}

impl Raster<'_> {
    fn map(&self, p: P) -> ab_glyph_rasterizer::Point {
        point(p[0] - self.origin[0], self.origin[1] - p[1])
    }
}

impl Sink for Raster<'_> {
    fn start(&mut self, p: P) {
        self.last = self.map(p);
    }

    fn line(&mut self, p: P) {
        let p = self.map(p);
        self.rasterizer.draw_line(self.last, p);
        self.last = p;
    }

    fn quad(&mut self, c: P, p: P) {
        let (c, p) = (self.map(c), self.map(p));
        self.rasterizer.draw_quad(self.last, c, p);
        self.last = p;
    }

    fn cubic(&mut self, c0: P, c1: P, p: P) {
        let (c0, c1, p) = (self.map(c0), self.map(c1), self.map(p));
        self.rasterizer.draw_cubic(self.last, c0, c1, p);
        self.last = p;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rasterize_coverage_phased;

    /// Noto Sans, cut to Latin-1.
    const NOTO: &[u8] = include_bytes!("../../macros/tests/fixtures/NotoSans-Latin.ttf");

    fn glyph(c: char) -> u16 {
        ttf_parser::Face::parse(NOTO, 0)
            .unwrap()
            .glyph_index(c)
            .unwrap()
            .0
    }

    fn ink(bitmap: &CoverageBitmap) -> u32 {
        bitmap.coverage.iter().map(|&c| u32::from(c)).sum()
    }

    #[test]
    fn a_zero_radius_is_the_bare_outline() {
        let g = glyph('a');
        for phase in [0.0, 0.25, 0.5, 0.75] {
            assert_eq!(
                rasterize_coverage_smoothed(NOTO, 0, &[], g, 26.0, phase, 0.0),
                rasterize_coverage_phased(NOTO, 0, &[], g, 26.0, phase),
            );
        }
    }

    /// A stem grows by the radius on each side and its top by twice it; the
    /// baseline stays.
    #[test]
    fn a_stem_grows_out_sideways_and_up() {
        let l = glyph('l');
        let bare = rasterize_coverage_phased(NOTO, 0, &[], l, 40.0, 0.0).unwrap();
        let grown = rasterize_coverage_smoothed(NOTO, 0, &[], l, 40.0, 0.0, 0.3).unwrap();
        let rows = |b: &CoverageBitmap| -> Vec<u32> {
            b.coverage
                .chunks(b.width as usize)
                .map(|row| row.iter().map(|&c| u32::from(c)).sum())
                .collect()
        };
        // The middle row of the stem: its width up by 2 r = 0.6 px.
        let (bare_rows, grown_rows) = (rows(&bare), rows(&grown));
        let mid = |b: &CoverageBitmap, rows: &[u32]| rows[(b.top - 10.0) as usize];
        let wider = mid(&grown, &grown_rows) as f32 - mid(&bare, &bare_rows) as f32;
        assert!(
            (wider / 255.0 - 0.6).abs() < 0.02,
            "the stem widens by {}",
            wider / 255.0
        );
        // The ink grows by the stem's widening and its top's rise, the
        // baseline where it was.
        let bottom = |b: &CoverageBitmap| b.top - b.height as f32;
        assert_eq!(bottom(&bare), bottom(&grown));
        let height = bare.height as f32;
        let added = (ink(&grown) as f32 - ink(&bare) as f32) / 255.0;
        let stem = ink(&bare) as f32 / 255.0 / height;
        let expected = 0.6 * height + 2.0 * 0.3 * stem;
        assert!(
            (added - expected).abs() < 0.08 * expected,
            "added {added} px of ink, expected {expected}"
        );
    }

    /// A counter shrinks as the outline grows: holes wind against their
    /// contour, so they move inward.
    #[test]
    fn a_counter_shrinks() {
        let o = glyph('o');
        let bare = rasterize_coverage_phased(NOTO, 0, &[], o, 30.0, 0.0).unwrap();
        let grown = rasterize_coverage_smoothed(NOTO, 0, &[], o, 30.0, 0.0, 0.3).unwrap();
        // The center of the counter stays empty, and the ink grows.
        let center = |b: &CoverageBitmap| {
            let (x, y) = (b.width / 2, b.height / 2);
            b.coverage[(y * b.width + x) as usize]
        };
        assert_eq!(center(&bare), 0);
        assert_eq!(center(&grown), 0);
        assert!(ink(&grown) > ink(&bare));
        // Ring perimeter × 2 r, about: the inner and outer edges each move
        // by r.
        let added = (ink(&grown) - ink(&bare)) as f32 / 255.0;
        assert!(added > 0.3 * 2.0 * 0.3 * 3.0 * 15.0, "added {added}");
    }
}
