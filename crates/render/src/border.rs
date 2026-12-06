//! A box's border drawn as more than one width and one color: each side its
//! own width and color, the two meeting on each corner's diagonal; solid,
//! dashed or dotted, the dashes fitted to each side so one sits on every
//! corner; inside the box's edge, astride it or outside it; painted with a
//! gradient.
//!
//! It draws as a strip along the middle of the border in the line lane, two
//! vertices a station: the fragment antialiases the strip's sides from each
//! vertex's offset across it and cuts the dashes from the distance along it,
//! so a dashed border is no more vertices than a solid one, and a sample
//! takes the border once however thin it is. A corner's curve is cut into
//! chords within a tenth of a device pixel of it. The renderer keeps each
//! strip for as long as the border and its size stay.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
use std::sync::Arc;

use viso_math::Insets;

use crate::SmoothCorner;
use crate::cuts::{CutBytes, CutKey, Cuts, Fold};
use crate::gradient_lut::LutKey;
use crate::primitive::{
    AnalyticRRect, Border, CornerShape, Corners, GradientPaint, LineDash, LineMesh, LineVertex,
    MeshPlace, Point, Rect, Rgba,
};

/// How far a corner's chords may stray from its curve, in device pixels;
/// the stations sit half that outside it, so a chord's middle lies as far
/// inside.
const TOLERANCE_PX: f32 = 0.05;

/// The longest stretch, in device pixels, between two stations of a border
/// a gradient paints, so its colors follow the ramp.
const PAINT_STEP_PX: f32 = 6.0;

/// How far, in device pixels, a dash's end may step where two of a curve's
/// chords meet: each chord's dashes end square across it.
const DASH_STEP_PX: f32 = 0.125;

/// The most chords a corner's quarter turn is cut into.
const MAX_ARC_STEPS: f32 = 64.0;

/// The units one dash period spans along the strip.
const PERIOD: f32 = 16.0;

/// How a [`BoxBorder`]'s line runs along it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BorderStyle {
    /// Unbroken.
    #[default]
    Solid,
    /// In dashes, a dash centered on each corner.
    Dashed,
    /// In round dots as wide as the line, a dot on each corner.
    Dotted,
}

/// Where a [`BoxBorder`] lies against its box's edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BorderAlign {
    /// Inside the edge, over the box's fill.
    #[default]
    Inside,
    /// Astride the edge, half in and half out.
    Center,
    /// Outside the edge, taking nothing from the box: an outline or a
    /// focus ring.
    Outside,
}

impl BorderAlign {
    /// The share of its width a border lies past the box's edge.
    fn outside(self) -> f32 {
        match self {
            BorderAlign::Inside => 0.0,
            BorderAlign::Center => 0.5,
            BorderAlign::Outside => 1.0,
        }
    }
}

/// A box's border: each side's width and color, how its line runs, where
/// it lies against the edge and what paints it.
///
/// Its corners are the box's as its fill takes them: a border inside the
/// edge follows the fill's curve, one outside it a curve its width wider
/// (a sharp corner stays sharp). Where two sides of different widths meet,
/// the inner curve is the outer one less each side's width, and the two
/// colors part on the line between the corner's outer and inner points, at
/// a share of the turn the widths set. Sides that do not fit in the box
/// shrink to meet.
///
/// A plain border — solid, inside, one width and one color — draws as a
/// rounded rect's ([`BoxBorder::plain`]).
#[derive(Debug, Clone, PartialEq)]
pub struct BoxBorder {
    /// The box, in points.
    pub rect: Rect,
    /// The box's corner radii, as its fill takes them.
    pub radius: Corners,
    /// Each side's width, in points.
    pub widths: Insets,
    /// Each side's color, straight linear: top, right, bottom, left.
    pub colors: [Rgba; 4],
    /// How the line runs.
    pub style: BorderStyle,
    /// Where it lies against the edge.
    pub align: BorderAlign,
    /// The dash and gap lengths, in points, of a dashed border, fitted to
    /// each side; for a dotted one their sum spaces the dots. `None` takes
    /// the style's: dashes three widths long two widths apart, dots two
    /// widths apart.
    pub dash: Option<[f32; 2]>,
    /// How far the dashes have moved clockwise, in points of the pattern:
    /// one dash and gap's length moves each dash on to the next one's place.
    pub phase: f32,
    /// A gradient, in the primitive's space, painting the border in place
    /// of its colors, each side's alpha scaling it.
    pub paint: Option<Arc<GradientPaint>>,
}

impl BoxBorder {
    /// `border` round the box `rect` rounded by `radius`: one width and one
    /// color, solid, inside the edge.
    pub fn new(rect: Rect, radius: Corners, border: Border) -> BoxBorder {
        let w = border.width;
        BoxBorder {
            rect,
            radius,
            widths: Insets {
                top: w,
                right: w,
                bottom: w,
                left: w,
            },
            colors: [border.color; 4],
            style: BorderStyle::Solid,
            align: BorderAlign::Inside,
            dash: None,
            phase: 0.0,
            paint: None,
        }
    }

    /// The rounded rect drawing it, when it is plain: solid, inside the
    /// edge, one width and one color, no gradient.
    pub fn plain(&self) -> Option<AnalyticRRect> {
        let w = self.widths;
        let one_width = w.right == w.top && w.bottom == w.top && w.left == w.top;
        let one_color = self.colors.iter().all(|c| *c == self.colors[0]);
        let plain = one_width
            && one_color
            && self.style == BorderStyle::Solid
            && self.align == BorderAlign::Inside
            && self.paint.is_none();
        plain.then_some(AnalyticRRect {
            rect: self.rect,
            color: Rgba::TRANSPARENT,
            radius: self.radius,
            border: Border {
                width: w.top.max(0.0),
                color: self.colors[0],
            },
        })
    }

    /// Each side's width as it draws: none negative, and the sides inside
    /// the box shrunk to meet where they would cross.
    fn fitted(&self) -> Insets {
        let width = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
        let mut w = Insets {
            top: width(self.widths.top),
            right: width(self.widths.right),
            bottom: width(self.widths.bottom),
            left: width(self.widths.left),
        };
        let inside = 1.0 - self.align.outside();
        let fit = |a: &mut f32, b: &mut f32, room: f32| {
            let need = inside * (*a + *b);
            let room = room.max(0.0);
            if need > room {
                let k = room / need;
                *a *= k;
                *b *= k;
            }
        };
        fit(&mut w.left, &mut w.right, self.rect.w);
        fit(&mut w.top, &mut w.bottom, self.rect.h);
        w
    }

    /// The box the border reaches out to: `rect` grown by the share of each
    /// side's width its alignment lays past the edge.
    pub fn bounds(&self) -> Rect {
        let w = self.fitted();
        let f = self.align.outside();
        Rect::new(
            self.rect.x - f * w.left,
            self.rect.y - f * w.top,
            self.rect.w + f * (w.left + w.right),
            self.rect.h + f * (w.top + w.bottom),
        )
    }

    /// The strip drawing it at `scale` device pixels a point.
    pub fn lines(&self, scale: f32) -> LineMesh {
        self.placed(strip(self, scale))
    }

    /// The local strip `cut` placed at the box.
    fn placed(&self, cut: StripCut) -> LineMesh {
        LineMesh::new(cut.vertices, cut.indices, cut.frame).placed(MeshPlace {
            scale: [1.0, 1.0],
            offset: [self.rect.x, self.rect.y],
        })
    }
}

/// One corner of the border, in the box's points from its top-left.
#[derive(Debug, Clone, Copy)]
struct Corner {
    /// The corner of the box the border reaches out to.
    c: [f32; 2],
    /// Which way is out from it on each axis.
    s: [f32; 2],
    /// The outer curve's radii, zero for a sharp corner.
    r: [f32; 2],
    /// The inner curve's radii, zero for a sharp inner corner.
    ir: [f32; 2],
    /// The widths of the side running down to it and of the side running
    /// across to it.
    w: [f32; 2],
    /// The turn, from where the side running down to it meets the curve,
    /// at which that side's part of the corner gives way to the other's.
    split: f32,
    /// How many chords a quarter turn of its curve is cut into.
    steps: f32,
    /// The shape its curves take.
    shape: CornerShape,
    /// How far out, as a share of a curve's radius, its stations sit from
    /// the curve: half a chord's sagitta.
    bulge: f32,
    /// A smooth corner's curve parameters, outer then inner; its radii
    /// are then its reaches.
    smooth: [f32; 2],
}

/// Where the strip runs across the border at one point along it: the
/// outer edge's point and the inner's, the screen offsets taking each out
/// to the edge of its antialiasing, and half the border's width there.
#[derive(Debug, Clone, Copy)]
struct Station {
    o: [f32; 2],
    i: [f32; 2],
    mo: [f32; 2],
    mi: [f32; 2],
    h: f32,
}

impl Station {
    /// The middle of the border here.
    fn mid(&self) -> [f32; 2] {
        [(self.o[0] + self.i[0]) * 0.5, (self.o[1] + self.i[1]) * 0.5]
    }

    /// Its outer and inner points, each with the offset taking it out to
    /// the edge of its antialiasing and its signed offset across the
    /// border from the middle; `m` is half a device pixel.
    fn ends(&self, m: f32) -> [([f32; 2], [f32; 2], f32); 2] {
        let reach = self.h.max(m) + m;
        [(self.o, self.mo, -reach), (self.i, self.mi, reach)]
    }

    /// The station `t` of the way from `a` to `b`, along a straight side.
    fn between(a: &Station, b: &Station, t: f32) -> Station {
        let mix = |p: [f32; 2], q: [f32; 2]| [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t];
        Station {
            o: mix(a.o, b.o),
            i: mix(a.i, b.i),
            mo: mix(a.mo, b.mo),
            mi: mix(a.mi, b.mi),
            h: a.h + (b.h - a.h) * t,
        }
    }
}

/// How far past the border's edge, in points, a station reaches to hold its
/// antialiasing, for a border `h` points half wide; `m` is half a device
/// pixel. A border under a pixel wide still spans one, fading.
fn margin(h: f32, m: f32) -> f32 {
    h.max(m) + m - h
}

/// The length of `v`: a border's points are far from where squaring them
/// overflows, so no `hypot`, which costs several times as much.
fn length(v: [f32; 2]) -> f32 {
    (v[0] * v[0] + v[1] * v[1]).sqrt()
}

/// The distance from `a` to `b`.
fn far(a: [f32; 2], b: [f32; 2]) -> f32 {
    length([b[0] - a[0], b[1] - a[1]])
}

/// The two triangles of the quad between the stations whose outer vertices
/// are `a` and `b`, each followed by its inner one.
fn quad(a: u32, b: u32) -> [u32; 6] {
    [a, b, b + 1, a, b + 1, a + 1]
}

fn unit(v: [f32; 2]) -> [f32; 2] {
    let len = length(v);
    if len > 1e-12 {
        [v[0] / len, v[1] / len]
    } else {
        [0.0, 0.0]
    }
}

impl Corner {
    fn sharp(&self) -> bool {
        self.r[0] <= 0.0
    }

    /// The station at turn `theta` round the corner, 0 where its curve
    /// meets the side running down to it and a quarter turn where it meets
    /// the side running across; on a sharp corner the one station, as the
    /// side half `half` points wide takes it. `m` is half a device pixel.
    fn station(&self, theta: f32, half: f32, m: f32) -> Station {
        let [sx, sy] = self.s;
        let [wx, wy] = self.w;
        if self.sharp() {
            // The two sides' margins meet at a miter; there is none along
            // a side with no width.
            let ext = margin(half, m);
            let mx = if wx > 0.0 { sx * ext } else { 0.0 };
            let my = if wy > 0.0 { sy * ext } else { 0.0 };
            return Station {
                o: self.c,
                i: [self.c[0] - sx * wx, self.c[1] - sy * wy],
                mo: [mx, my],
                mi: [-mx, -my],
                h: half,
            };
        }
        let (u, g) = self.curve(theta, self.smooth[0]);
        let [rx, ry] = self.r;
        let o = [
            self.c[0] - sx * rx * (1.0 - u[0]),
            self.c[1] - sy * ry * (1.0 - u[1]),
        ];
        let mut no = unit([sx * g[0] / rx, sy * g[1] / ry]);
        let [irx, iry] = self.ir;
        let (u, g) = if self.shape.is_smooth() {
            self.curve(theta, self.smooth[1])
        } else {
            (u, g)
        };
        let (i, mut ni) = if irx > 0.0 {
            (
                [
                    self.c[0] - sx * (wx + irx * (1.0 - u[0])),
                    self.c[1] - sy * (wy + iry * (1.0 - u[1])),
                ],
                unit([sx * g[0] / irx, sy * g[1] / iry]),
            )
        } else {
            ([self.c[0] - sx * wx, self.c[1] - sy * wy], [sx, sy])
        };
        // Where the curve ends against a side with no width, the border
        // ends on the box's edge: no margin reaches past it.
        if wx <= 0.0 && theta <= 0.0 {
            no[0] = 0.0;
            ni[0] = 0.0;
        }
        if wy <= 0.0 && theta >= FRAC_PI_2 {
            no[1] = 0.0;
            ni[1] = 0.0;
        }
        let h = 0.5 * far(o, i);
        let ext = margin(h, m);
        Station {
            o,
            i,
            mo: [no[0] * ext, no[1] * ext],
            mi: [-ni[0] * ext, -ni[1] * ext],
            h,
        }
    }

    /// Where turn `theta` lies on the corner's curve, from the curve's
    /// center in radii, and the way out of the box there before the radii
    /// scale it. A round curve's stations sit half a chord's sagitta out
    /// but for its ends, which meet the straight sides where they lie; a
    /// shaped one is the superellipse of its parameter, turned inside out
    /// about the corner's square when concave; a smooth one is the curve of
    /// parameter `smooth` at polar angle `theta`.
    fn curve(&self, theta: f32, smooth: f32) -> ([f32; 2], [f32; 2]) {
        if self.shape.is_smooth() {
            let curve = SmoothCorner {
                reach: 1.0,
                a: smooth,
            };
            let (u, _) = curve.point(theta.clamp(0.0, FRAC_PI_2));
            return (u, curve.slope(u));
        }
        let (sin, cos) = theta.sin_cos();
        let (sin, cos) = (sin.max(0.0), cos.max(0.0));
        let k = self.shape.k();
        if self.shape.is_round() {
            let out = if theta <= 0.0 || theta >= FRAC_PI_2 {
                1.0
            } else {
                1.0 + self.bulge
            };
            return ([out * cos, out * sin], [cos, sin]);
        }
        let n = k.abs().exp2();
        let e = 2.0 / n;
        let slope = |v: f32| v.powf(n - 1.0);
        if k < 0.0 {
            let v = [sin.powf(e), cos.powf(e)];
            ([1.0 - v[0], 1.0 - v[1]], [slope(v[0]), slope(v[1])])
        } else {
            let u = [cos.powf(e), sin.powf(e)];
            (u, [slope(u[0]), slope(u[1])])
        }
    }

    /// The stations from turn `from` to `to` round the corner, both ends
    /// included, for a side half `half` points wide.
    fn arc(&self, out: &mut Vec<Station>, from: f32, to: f32, half: f32, m: f32) {
        if self.sharp() || (to - from).abs() < 1e-6 {
            out.push(self.station(from, half, m));
            return;
        }
        let n = ((to - from).abs() / FRAC_PI_2 * self.steps).ceil().max(1.0) as usize;
        out.extend(
            (0..=n).map(|j| self.station(from + (to - from) * j as f32 / n as f32, half, m)),
        );
    }
}

/// How many chords a quarter turn of a curve `radius_px` device pixels
/// round is cut into: within [`TOLERANCE_PX`] of it, no chord longer than
/// [`PAINT_STEP_PX`] when a gradient paints it, and, for dashes on a border
/// `dashed_px` device pixels half wide, turning little enough between
/// chords that their ends step no more than [`DASH_STEP_PX`].
fn arc_steps(radius_px: f32, painted: bool, dashed_px: f32) -> f32 {
    let r = radius_px.max(2.0 * TOLERANCE_PX);
    let chord = 2.0 * (1.0 - TOLERANCE_PX / r).clamp(-1.0, 1.0).acos();
    let mut n = (FRAC_PI_2 / chord.max(1e-3)).ceil();
    if painted {
        n = n.max((FRAC_PI_2 * radius_px / PAINT_STEP_PX).ceil());
    }
    n = n.max((FRAC_PI_2 * dashed_px / DASH_STEP_PX).ceil());
    n.clamp(1.0, MAX_ARC_STEPS)
}

/// The border's four corners, clockwise from the top-left, for widths `w`.
fn corners(b: &BoxBorder, w: Insets, scale: f32, painted: bool) -> [Corner; 4] {
    let f = b.align.outside();
    let dashed = b.style != BorderStyle::Solid;
    let (x0, y0) = (-f * w.left, -f * w.top);
    let (x1, y1) = (b.rect.w + f * w.right, b.rect.h + f * w.bottom);
    let n = b.radius.normalized(b.rect.w, b.rect.h);
    // A corner rounds as the box's fill does; a square one is sharp.
    let cap = 0.5 * b.rect.w.min(b.rect.h);
    let shape = n.shape;
    let square = shape == CornerShape::SQUARE;
    let half = [0.5 * b.rect.w, 0.5 * b.rect.h];
    let rounded = |r: f32| {
        if square {
            0.0
        } else {
            (2.0 * r).min(cap).max(0.0)
        }
    };
    [
        ([x0, y0], [-1.0, -1.0], n.left_top, [w.left, w.top]),
        ([x1, y0], [1.0, -1.0], n.right_top, [w.right, w.top]),
        ([x1, y1], [1.0, 1.0], n.right_bottom, [w.right, w.bottom]),
        ([x0, y1], [-1.0, 1.0], n.left_bottom, [w.left, w.bottom]),
    ]
    .map(|(c, s, r, wd)| {
        let radius = rounded(r);
        let (r, ir, smooth) = if shape.is_smooth() && radius > 0.0 {
            smooth_reaches(radius, half, wd, f)
        } else {
            let r = if radius > 0.0 {
                [radius + f * wd[0], radius + f * wd[1]]
            } else {
                [0.0; 2]
            };
            let ir = [r[0] - wd[0], r[1] - wd[1]];
            (r, ir, [0.0; 2])
        };
        let ir = if ir[0] > 0.0 && ir[1] > 0.0 {
            ir
        } else {
            [0.0; 2]
        };
        let split = if wd[0] + wd[1] > 0.0 {
            FRAC_PI_2 * wd[0] / (wd[0] + wd[1])
        } else {
            FRAC_PI_4
        };
        let steps = if r[0] > 0.0 {
            let half = if dashed {
                0.5 * wd[0].max(wd[1]) * scale
            } else {
                0.0
            };
            // A shaped curve bends harder than a round one somewhere along
            // it: twice the chords.
            let more = if shape.is_round() { 1.0 } else { 2.0 };
            (arc_steps(r[0].max(r[1]) * scale, painted, half) * more).min(MAX_ARC_STEPS)
        } else {
            0.0
        };
        let bulge = if steps > 0.0 {
            0.5 * (1.0 - (FRAC_PI_4 / steps).cos())
        } else {
            0.0
        };
        Corner {
            c,
            s,
            r,
            ir,
            w: wd,
            split,
            steps,
            shape,
            bulge,
            smooth,
        }
    })
}

/// A smooth corner of `radius`, as drawn, on a box `half` from its center
/// each way, bordered `w` wide on the sides it meets and `f` of that outside:
/// the reaches of its outer and inner curves along each side and their
/// parameters. Each edge is the curve of the radius it lies at, the inner
/// one the outer's radius less the border: concentric with it, not it
/// moved in.
fn smooth_reaches(
    radius: f32,
    half: [f32; 2],
    w: [f32; 2],
    f: f32,
) -> ([f32; 2], [f32; 2], [f32; 2]) {
    let mean = 0.5 * (w[0] + w[1]);
    let outer = half.map(|h| h + f * mean);
    let inner = outer.map(|h| (h - mean).max(0.0));
    let reach = |by: f32, half: [f32; 2]| SmoothCorner::of(radius + by, half).reach;
    (
        [reach(f * w[0], outer), reach(f * w[1], outer)],
        [reach(f * w[0] - w[0], inner), reach(f * w[1] - w[1], inner)],
        [
            SmoothCorner::of(radius + f * mean, outer).a,
            SmoothCorner::of(radius + f * mean - mean, inner).a,
        ],
    )
}

/// The stations of side `k` (top, right, bottom, left), clockwise from its
/// start corner's split to its end corner's; its straight run cut every
/// `step` points when a gradient paints it.
fn side(corners: &[Corner; 4], k: usize, half: f32, m: f32, step: Option<f32>) -> Vec<Station> {
    let (a, b) = (&corners[k], &corners[(k + 1) % 4]);
    // The top and the bottom run across to their corners, the other two
    // down to them.
    let end = if k.is_multiple_of(2) { FRAC_PI_2 } else { 0.0 };
    let mut out = Vec::new();
    a.arc(&mut out, a.split, end, half, m);
    let mut last = Vec::new();
    b.arc(&mut last, end, b.split, half, m);
    if let (Some(step), Some(from), Some(to)) = (step, out.last().copied(), last.first()) {
        let run = far(from.mid(), to.mid());
        let cuts = (run / step).ceil() as usize;
        out.extend((1..cuts).map(|j| Station::between(&from, to, j as f32 / cuts as f32)));
    }
    out.extend(last);
    out
}

/// A side's dashes: the pattern its vertices carry, whether their ends are
/// round, and the dash distance at a length along the side.
struct Pattern {
    dash: LineDash,
    round: bool,
    units: f32,
    start: f32,
}

impl Pattern {
    /// The pattern of a side `width` points wide and `len` long: a whole
    /// number of periods, the first centered on the side's start.
    fn of(b: &BoxBorder, width: f32, len: f32) -> Pattern {
        let solid = Pattern {
            dash: LineDash::SOLID,
            round: false,
            units: 0.0,
            start: 0.0,
        };
        let (on, off) = match b.style {
            BorderStyle::Solid => return solid,
            BorderStyle::Dashed => b
                .dash
                .map_or((3.0 * width, 2.0 * width), |[on, off]| (on, off)),
            BorderStyle::Dotted => (0.0, b.dash.map_or(2.0 * width, |[on, off]| on + off)),
        };
        let p = on + off;
        let dashed = b.style == BorderStyle::Dashed;
        let drawn = p > 0.0 && len > 0.0 && off > 0.0 && (on > 0.0 || !dashed);
        if !drawn {
            return solid;
        }
        let n = (len / p).round().max(1.0);
        let units = PERIOD * n / len;
        let shift = (b.phase / p).rem_euclid(1.0) * PERIOD;
        let shift = if shift.is_finite() { shift } else { 0.0 };
        if dashed {
            let on = (PERIOD * on / p * 4.0)
                .round()
                .clamp(1.0, PERIOD * 4.0 - 1.0)
                / 4.0;
            Pattern {
                dash: LineDash::new(&[on, PERIOD - on]),
                round: false,
                units,
                start: on * 0.5 - shift,
            }
        } else {
            Pattern {
                dash: LineDash::dots(PERIOD),
                round: true,
                units,
                start: -shift,
            }
        }
    }

    fn dist(&self, along: f32) -> f32 {
        along * self.units + self.start
    }
}

/// A border's strip, in the box's points from its top-left.
#[derive(Debug, Clone)]
struct StripCut {
    vertices: Arc<[LineVertex]>,
    indices: Arc<[u32]>,
    frame: MeshPlace,
}

impl CutBytes for StripCut {
    fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.vertices) + std::mem::size_of_val(&*self.indices)
    }
}

/// Cut `b` into its strip at `scale`.
fn strip(b: &BoxBorder, scale: f32) -> StripCut {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let m = 0.5 / scale;
    let w = b.fitted();
    let painted = b.paint.is_some();
    let corners = corners(b, w, scale, painted);
    let widths = [w.top, w.right, w.bottom, w.left];
    let step = painted.then_some(PAINT_STEP_PX / scale);
    let sides: Vec<(usize, Vec<Station>)> = if b.rect.w > 0.0 && b.rect.h > 0.0 {
        (0..4)
            .filter(|&k| widths[k] > 0.0)
            .map(|k| (k, side(&corners, k, widths[k] * 0.5, m, step)))
            .collect()
    } else {
        Vec::new()
    };
    let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
    for s in sides.iter().flat_map(|(_, st)| st) {
        for p in [s.o, s.i] {
            for a in 0..2 {
                lo[a] = lo[a].min(p[a]);
                hi[a] = hi[a].max(p[a]);
            }
        }
    }
    if sides.is_empty() {
        return StripCut {
            vertices: Arc::new([]),
            indices: Arc::new([]),
            frame: MeshPlace::IDENTITY,
        };
    }
    let frame = LineMesh::frame_over(lo, hi);
    let ramp = b
        .paint
        .as_deref()
        .map(|p| (p, LutKey::new(&p.stops, p.interp, p.extend)));
    let origin = [b.rect.x, b.rect.y];
    let count: usize = sides.iter().map(|(_, st)| st.len()).sum();
    let mut vertices = Vec::with_capacity(2 * count);
    let mut indices = Vec::with_capacity(6 * count);
    for (k, stations) in &sides {
        let color = b.colors[*k];
        let len: f32 = stations
            .windows(2)
            .map(|p| far(p[0].mid(), p[1].mid()))
            .sum();
        let pattern = Pattern::of(b, widths[*k], len);
        let vertex = |s: &Station, p: [f32; 2], extrude, across, dist| {
            let rgba = match &ramp {
                Some((paint, lut)) => {
                    match paint.t_at(Point::new(p[0] + origin[0], p[1] + origin[1])) {
                        Some(t) => {
                            let g = lut.sample(t);
                            [g.r, g.g, g.b, g.a * color.a]
                        }
                        None => [0.0; 4],
                    }
                }
                None => [color.r, color.g, color.b, color.a],
            };
            LineVertex::new(
                LineMesh::quantize(frame, p),
                extrude,
                rgba,
                dist,
                s.h,
                across,
                pattern.dash,
                pattern.round,
            )
        };
        if pattern.dash == LineDash::SOLID {
            // Unbroken: a station's two vertices serve the quads either side.
            let base = vertices.len() as u32;
            for s in stations {
                for (p, extrude, across) in s.ends(m) {
                    vertices.push(vertex(s, p, extrude, across, 0.0));
                }
            }
            for j in 0..stations.len() as u32 - 1 {
                indices.extend(quad(base + 2 * j, base + 2 * j + 2));
            }
            continue;
        }
        // Dashed: each quad has its own four vertices, their distances along
        // one plane, square across its chord where they land, margins and
        // all. Then both its triangles slope alike, so a dash end's
        // antialiasing is the same however a device takes the slope, and a
        // dash ends square across the border even where a corner's station
        // is slanted.
        let mut along = 0.0;
        for pair in stations.windows(2) {
            let (m0, m1) = (pair[0].mid(), pair[1].mid());
            let run = far(m0, m1);
            if run <= 1e-6 {
                continue;
            }
            let way = [(m1[0] - m0[0]) / run, (m1[1] - m0[1]) / run];
            let base = vertices.len() as u32;
            for s in pair {
                for (p, extrude, across) in s.ends(m) {
                    let at = [p[0] + extrude[0] - m0[0], p[1] + extrude[1] - m0[1]];
                    let dist = pattern.dist(along + at[0] * way[0] + at[1] * way[1]);
                    vertices.push(vertex(s, p, extrude, across, dist));
                }
            }
            along += run;
            indices.extend(quad(base, base + 2));
        }
    }
    StripCut {
        vertices: vertices.into(),
        indices: indices.into(),
        frame,
    }
}

/// What a strip is cut from: the border at a size and a scale, its place
/// left out unless a gradient paints it where it lies.
#[derive(Debug)]
struct StripKey {
    border: BoxBorder,
    scale: u32,
}

impl StripKey {
    fn of(b: &BoxBorder, scale: f32) -> StripKey {
        let mut border = b.clone();
        if border.paint.is_none() {
            border.rect.x = 0.0;
            border.rect.y = 0.0;
        }
        StripKey {
            border,
            scale: scale.to_bits(),
        }
    }
}

impl CutKey for StripKey {
    fn hash(&self) -> u64 {
        let b = &self.border;
        let mut h = Fold::default();
        h.add(self.scale);
        h.add(b.style as u32 | (b.align as u32) << 4 | u32::from(b.dash.is_some()) << 8);
        h.floats(&[b.rect.x, b.rect.y, b.rect.w, b.rect.h]);
        h.floats(&b.radius.to_array());
        h.floats(&[b.radius.shape.k()]);
        h.floats(&[b.widths.top, b.widths.right, b.widths.bottom, b.widths.left]);
        for c in &b.colors {
            h.floats(&[c.r, c.g, c.b, c.a]);
        }
        h.floats(&b.dash.unwrap_or_default());
        h.floats(&[b.phase]);
        if let Some(paint) = &b.paint {
            h.add(paint.kind as u32 | (paint.extend as u32) << 4 | (paint.interp as u32) << 8);
            h.floats(&[paint.p0.x, paint.p0.y, paint.p1.x, paint.p1.y]);
            if let Some(r) = &paint.radial {
                h.floats(&[r.focus.x, r.focus.y, r.focus_radius]);
                h.floats(&r.axes.v);
            }
            for stop in &paint.stops {
                let c = stop.color;
                h.floats(&[stop.offset, c.r, c.g, c.b, c.a]);
            }
        }
        h.0
    }

    fn matches(&self, other: &StripKey) -> bool {
        self.scale == other.scale && self.border == other.border
    }
}

/// The renderer's strips of the borders it draws, by what they are cut
/// from, so a border that stays (or only moves) is cut once.
#[derive(Debug, Default)]
pub(crate) struct BorderStrips {
    cuts: Cuts<StripKey, StripCut>,
}

impl BorderStrips {
    /// Start an upload, letting go of the strips no recent upload used.
    pub(crate) fn begin_upload(&mut self) {
        self.cuts.begin_upload();
    }

    /// The strip drawing `b` at `scale`, cut now or before.
    pub(crate) fn lines(&mut self, b: &BoxBorder, scale: f32) -> LineMesh {
        b.placed(self.cuts.get(StripKey::of(b, scale), || strip(b, scale)))
    }

    /// How many strips it has cut.
    #[cfg(test)]
    pub(crate) fn made(&self) -> u64 {
        self.cuts.made()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Rgba = Rgba::new(1.0, 1.0, 1.0, 1.0);

    fn border(w: f32, h: f32, width: f32) -> BoxBorder {
        BoxBorder {
            style: BorderStyle::Dashed,
            ..BoxBorder::new(
                Rect::new(0.0, 0.0, w, h),
                Corners::uniform(4.0),
                Border {
                    width,
                    color: WHITE,
                },
            )
        }
    }

    #[test]
    fn a_side_holds_a_whole_number_of_periods() {
        let b = border(100.0, 60.0, 2.0);
        let w = b.fitted();
        let corners = corners(&b, w, 2.0, false);
        for k in 0..4 {
            let stations = side(&corners, k, 1.0, 0.25, None);
            let len: f32 = stations
                .windows(2)
                .map(|p| {
                    let (a, c) = (p[0].mid(), p[1].mid());
                    (c[0] - a[0]).hypot(c[1] - a[1])
                })
                .sum();
            let pattern = Pattern::of(&b, 2.0, len);
            // Its last station is as far into its period as its first.
            let (first, last) = (pattern.dist(0.0), pattern.dist(len));
            let turns = (last - first) / PERIOD;
            assert!((turns - turns.round()).abs() < 1e-3, "side {k}: {turns}");
            assert!(turns.round() >= 1.0);
        }
    }

    #[test]
    fn a_side_with_no_width_draws_nothing() {
        let b = BoxBorder {
            widths: Insets {
                top: 0.0,
                right: 0.0,
                bottom: 2.0,
                left: 0.0,
            },
            ..border(100.0, 60.0, 2.0)
        };
        let one = b.lines(2.0);
        let all = border(100.0, 60.0, 2.0).lines(2.0);
        assert!(!one.vertices.is_empty());
        // Its two corners' curves, whole, against four sides' halves.
        assert!(one.vertices.len() * 3 < all.vertices.len() * 2);
        // Nothing reaches past the box's left, right or top edge.
        for v in one.vertices.iter() {
            let [x, y] = one.position(v);
            assert!((-0.01..=100.01).contains(&x) && y > 30.0, "({x}, {y})");
        }
    }

    #[test]
    fn sides_too_wide_for_the_box_shrink_to_meet() {
        let b = BoxBorder {
            widths: Insets {
                top: 40.0,
                right: 10.0,
                bottom: 40.0,
                left: 30.0,
            },
            ..border(20.0, 60.0, 2.0)
        };
        let w = b.fitted();
        assert_eq!(w.left + w.right, 20.0);
        assert_eq!(w.top + w.bottom, 60.0);
        assert_eq!(w.left, 15.0);
        // Outside the box, nothing shrinks.
        let out = BoxBorder {
            align: BorderAlign::Outside,
            ..b
        };
        assert_eq!(out.fitted().left, 30.0);
    }

    #[test]
    fn a_strip_is_cut_once_while_its_border_stays_or_moves() {
        let mut strips = BorderStrips::default();
        let b = border(100.0, 60.0, 2.0);
        strips.begin_upload();
        let a = strips.lines(&b, 2.0);
        let moved = BoxBorder {
            rect: Rect::new(40.0, 70.0, 100.0, 60.0),
            ..b.clone()
        };
        let c = strips.lines(&moved, 2.0);
        assert!(Arc::ptr_eq(&a.vertices, &c.vertices));
        assert_eq!(c.place.offset, [40.0, 70.0]);
        assert_eq!(strips.made(), 1);
        // A new phase, scale or color cuts again; so does a move under a
        // gradient, which paints where the border lies.
        strips.lines(
            &BoxBorder {
                phase: 1.0,
                ..b.clone()
            },
            2.0,
        );
        strips.lines(&b, 1.0);
        assert_eq!(strips.made(), 3);
        let paint = Arc::new(GradientPaint::linear(
            crate::primitive::Point::new(0.0, 0.0),
            crate::primitive::Point::new(100.0, 0.0),
            Vec::new(),
        ));
        let painted = BoxBorder {
            paint: Some(paint),
            ..b.clone()
        };
        strips.lines(&painted, 2.0);
        strips.lines(
            &BoxBorder {
                rect: moved.rect,
                ..painted
            },
            2.0,
        );
        assert_eq!(strips.made(), 5);
    }
}
