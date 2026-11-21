//! SMIL animation: `<animate>`, `<animateTransform>` and `<set>` children
//! of an element, read once into [`Animation`]s on the element's group and
//! sampled at any time without parsing again.
//!
//! An animation names what it moves ([`AnimTarget`]) and its values: from
//! `values`, else `from`/`to`/`by` (a missing `from` is the element's own
//! value). Its timing is `begin` (the first offset of its list; an event or
//! `indefinite` never begins), `dur`, `repeatCount`/`repeatDur` and `fill`
//! (`freeze` holds the last value, `remove` lets the element's own show).
//! Between values it moves linearly, by `keyTimes`, by `keySplines`
//! (`calcMode="spline"`) or in steps (`discrete`, and `<set>`); `paced`
//! moves evenly. A geometry attribute of a basic shape (`x`, `r`, `width`,
//! …) is read as the shape's outline at each value, so it animates as a
//! morph of `d`; outlines of different commands step instead of moving.

use std::sync::Arc;

use crate::color::{Color, parse_color};
use crate::geom::{Affine2, PathData, Segment, Vec2};
use crate::syntax;

/// What an animation moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimTarget {
    /// The group's opacity.
    Opacity,
    FillOpacity,
    StrokeOpacity,
    StrokeWidth,
    /// The fill's color.
    Fill,
    /// The stroke's color.
    Stroke,
    /// The outline (`d`, or a shape's geometry).
    Data,
    /// The transform, of this kind.
    Transform(TransformKind),
}

/// The kind of an `<animateTransform>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformKind {
    Translate,
    Scale,
    /// Degrees, about an optional center.
    Rotate,
    SkewX,
    SkewY,
}

/// The values an animation moves between.
#[derive(Debug, Clone, PartialEq)]
pub enum AnimValues {
    /// Numbers, or up to three for a transform (`tx ty`, `sx sy`,
    /// `angle cx cy`).
    Numbers(Vec<[f32; 3]>),
    Colors(Vec<Color>),
    Paths(Vec<Arc<PathData>>),
}

impl AnimValues {
    fn len(&self) -> usize {
        match self {
            AnimValues::Numbers(v) => v.len(),
            AnimValues::Colors(v) => v.len(),
            AnimValues::Paths(v) => v.len(),
        }
    }
}

/// How an animation moves between its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CalcMode {
    Linear,
    Discrete,
    /// By `keySplines`, one cubic easing a step.
    Spline,
}

/// One SMIL animation of an element. See the [module docs](self).
#[derive(Debug, Clone, PartialEq)]
pub struct Animation {
    pub target: AnimTarget,
    pub values: AnimValues,
    /// Where in its duration each value falls, from 0 to 1, one a value;
    /// empty for evenly spaced.
    pub key_times: Vec<f32>,
    /// A step's easing (`x1 y1 x2 y2`), one a step, for [`CalcMode::Spline`].
    pub key_splines: Vec<[f32; 4]>,
    pub mode: CalcMode,
    /// When it begins and how long one run lasts, in seconds; infinite for
    /// never and for indefinitely.
    pub begin: f32,
    pub dur: f32,
    /// How many runs; infinite for indefinitely.
    pub repeat: f32,
    /// How long all its runs may last, if bounded.
    pub repeat_dur: Option<f32>,
    /// Whether its last value holds once it ends.
    pub freeze: bool,
    /// Whether it adds to the element's own value (`additive="sum"`) rather
    /// than replacing it.
    pub additive: bool,
}

/// Where an animation is at a time: between values `from` and `to`, `t` of
/// the way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub from: usize,
    pub to: usize,
    pub t: f32,
}

impl Animation {
    /// When it ends, in seconds; infinite for one that runs on.
    pub fn end(&self) -> f32 {
        if !self.begin.is_finite() {
            return f32::INFINITY;
        }
        let runs = self.dur * self.repeat;
        let active = match self.repeat_dur {
            Some(d) => runs.min(d),
            None => runs,
        };
        self.begin + active
    }

    /// Where it is at `time` seconds; `None` before it begins and after it
    /// ends unless frozen.
    pub fn step(&self, time: f32) -> Option<Step> {
        let n = self.values.len();
        if n == 0 || time.is_nan() || time < self.begin {
            return None;
        }
        let end = self.end();
        let last = Step {
            from: n - 1,
            to: n - 1,
            t: 0.0,
        };
        if time >= end {
            if !self.freeze {
                return None;
            }
            // Frozen where the active time stopped.
            let active = end - self.begin;
            let into = if self.dur > 0.0 && self.dur.is_finite() {
                let r = active % self.dur;
                if r == 0.0 { self.dur } else { r }
            } else {
                return Some(last);
            };
            return Some(self.at(into / self.dur));
        }
        if self.dur.is_nan() || self.dur <= 0.0 || !self.dur.is_finite() {
            // No duration: the first value holds.
            return Some(Step {
                from: 0,
                to: 0,
                t: 0.0,
            });
        }
        let into = (time - self.begin) % self.dur;
        Some(self.at(into / self.dur))
    }

    /// Where it is `p` of the way through one run.
    fn at(&self, p: f32) -> Step {
        let n = self.values.len();
        if n == 1 {
            return Step {
                from: 0,
                to: 0,
                t: 0.0,
            };
        }
        let times: Vec<f32> = if self.key_times.len() == n {
            self.key_times.clone()
        } else if self.mode == CalcMode::Discrete {
            (0..n).map(|i| i as f32 / n as f32).collect()
        } else {
            (0..n).map(|i| i as f32 / (n - 1) as f32).collect()
        };
        let p = p.clamp(0.0, 1.0);
        // The last value at or before `p`.
        let k = times.iter().rposition(|&t| t <= p).unwrap_or(0);
        if self.mode == CalcMode::Discrete || k + 1 >= n {
            return Step {
                from: k,
                to: k,
                t: 0.0,
            };
        }
        let span = times[k + 1] - times[k];
        let mut t = if span > 0.0 {
            (p - times[k]) / span
        } else {
            0.0
        };
        if self.mode == CalcMode::Spline
            && let Some(&[x1, y1, x2, y2]) = self.key_splines.get(k)
        {
            t = spline(x1, y1, x2, y2, t);
        }
        Step {
            from: k,
            to: k + 1,
            t,
        }
    }

    /// Its number (the first of a transform's) at `time`.
    pub fn number(&self, time: f32) -> Option<f32> {
        let AnimValues::Numbers(v) = &self.values else {
            return None;
        };
        let s = self.step(time)?;
        Some(v[s.from][0] + (v[s.to][0] - v[s.from][0]) * s.t)
    }

    /// Its color at `time`.
    pub fn color(&self, time: f32) -> Option<Color> {
        let AnimValues::Colors(v) = &self.values else {
            return None;
        };
        let s = self.step(time)?;
        let (a, b) = (v[s.from], v[s.to]);
        let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * s.t).round() as u8;
        Some(Color::new(
            mix(a.r, b.r),
            mix(a.g, b.g),
            mix(a.b, b.b),
            mix(a.a, b.a),
        ))
    }

    /// Its outline at `time`: two outlines of the same commands moved
    /// point by point, others in steps.
    pub fn path(&self, time: f32) -> Option<Arc<PathData>> {
        let AnimValues::Paths(v) = &self.values else {
            return None;
        };
        let s = self.step(time)?;
        let (a, b) = (&v[s.from], &v[s.to]);
        if s.t == 0.0 || Arc::ptr_eq(a, b) {
            return Some(a.clone());
        }
        Some(Arc::new(morph(a, b, s.t).unwrap_or_else(|| {
            if s.t < 0.5 {
                (**a).clone()
            } else {
                (**b).clone()
            }
        })))
    }

    /// Its transform at `time`.
    pub fn transform(&self, time: f32) -> Option<Affine2> {
        let AnimTarget::Transform(kind) = self.target else {
            return None;
        };
        let AnimValues::Numbers(v) = &self.values else {
            return None;
        };
        let s = self.step(time)?;
        let p: [f32; 3] =
            core::array::from_fn(|i| v[s.from][i] + (v[s.to][i] - v[s.from][i]) * s.t);
        Some(match kind {
            TransformKind::Translate => Affine2::translate(p[0], p[1]),
            TransformKind::Scale => Affine2::scale(p[0], p[1]),
            TransformKind::Rotate => Affine2::translate(p[1], p[2])
                .pre_concat(&Affine2::from_rotation(p[0].to_radians()))
                .pre_concat(&Affine2::translate(-p[1], -p[2])),
            TransformKind::SkewX => Affine2::skew_x(p[0].to_radians()),
            TransformKind::SkewY => Affine2::skew_y(p[0].to_radians()),
        })
    }
}

/// `b` and `a`, the same commands, `t` of the way from `a` to `b`.
fn morph(a: &PathData, b: &PathData, t: f32) -> Option<PathData> {
    let (sa, sb) = (a.segments(), b.segments());
    if sa.len() != sb.len() {
        return None;
    }
    let lerp = |p: Vec2, q: Vec2| Vec2::new(p.x + (q.x - p.x) * t, p.y + (q.y - p.y) * t);
    let mut out = PathData::new();
    for (x, y) in sa.iter().zip(sb) {
        match (*x, *y) {
            (Segment::MoveTo(p), Segment::MoveTo(q)) => {
                let m = lerp(p, q);
                out.move_to(m.x, m.y);
            }
            (Segment::LineTo(p), Segment::LineTo(q)) => {
                let m = lerp(p, q);
                out.line_to(m.x, m.y);
            }
            (Segment::QuadTo(c, p), Segment::QuadTo(d, q)) => {
                let (c, p) = (lerp(c, d), lerp(p, q));
                out.quad_to(c.x, c.y, p.x, p.y);
            }
            (Segment::CubicTo(c0, c1, p), Segment::CubicTo(d0, d1, q)) => {
                let (c0, c1, p) = (lerp(c0, d0), lerp(c1, d1), lerp(p, q));
                out.cubic_to(c0.x, c0.y, c1.x, c1.y, p.x, p.y);
            }
            (Segment::Close, Segment::Close) => out.close(),
            _ => return None,
        }
    }
    Some(out)
}

/// The cubic easing through `(0,0) (x1,y1) (x2,y2) (1,1)` at `x`.
fn spline(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let bez = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // The curve's parameter at `x`, by bisection: x is monotonic in it.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..32 {
        let mid = (lo + hi) * 0.5;
        if bez(x1, x2, mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bez(y1, y2, (lo + hi) * 0.5)
}

/// A SMIL clock value in seconds: `2s`, `500ms`, `1.5min`, `0.5h`, `3`,
/// `01:02:03.5`, `02:03`; `None` for anything else.
pub(crate) fn clock(s: &str) -> Option<f32> {
    let s = s.trim();
    if s.contains(':') {
        let parts: Vec<f32> = s
            .split(':')
            .map(|p| p.trim().parse().ok())
            .collect::<Option<_>>()?;
        return match parts.as_slice() {
            [m, sec] => Some(m * 60.0 + sec),
            [h, m, sec] => Some(h * 3600.0 + m * 60.0 + sec),
            _ => None,
        };
    }
    let (num, scale) = if let Some(n) = s.strip_suffix("ms") {
        (n, 0.001)
    } else if let Some(n) = s.strip_suffix("min") {
        (n, 60.0)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600.0)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1.0)
    } else {
        (s, 1.0)
    };
    let v: f32 = num.trim().parse().ok()?;
    (v.is_finite()).then_some(v * scale)
}

/// When a `begin` list first begins: its earliest plain offset; an event, a
/// sync base or `indefinite` alone never does.
pub(crate) fn begin(s: Option<&str>) -> f32 {
    let Some(s) = s else { return 0.0 };
    s.split(';').filter_map(clock).fold(f32::INFINITY, f32::min)
}

/// The attribute an `<animate>` or `<set>` names, as what it moves.
pub(crate) fn target_of(attribute: &str) -> Option<AnimTarget> {
    Some(match attribute {
        "opacity" => AnimTarget::Opacity,
        "fill-opacity" => AnimTarget::FillOpacity,
        "stroke-opacity" => AnimTarget::StrokeOpacity,
        "stroke-width" => AnimTarget::StrokeWidth,
        "fill" => AnimTarget::Fill,
        "stroke" => AnimTarget::Stroke,
        "d" | "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "rx" | "ry" | "x1" | "y1"
        | "x2" | "y2" | "points" => AnimTarget::Data,
        _ => return None,
    })
}

/// The kind an `<animateTransform>`'s `type` names.
pub(crate) fn kind_of(s: Option<&str>) -> TransformKind {
    match s.map(str::trim) {
        Some("scale") => TransformKind::Scale,
        Some("rotate") => TransformKind::Rotate,
        Some("skewX") => TransformKind::SkewX,
        Some("skewY") => TransformKind::SkewY,
        _ => TransformKind::Translate,
    }
}

/// A transform value of `kind`: its numbers, a scale's second the first
/// again, the rest 0.
pub(crate) fn transform_value(kind: TransformKind, s: &str) -> Option<[f32; 3]> {
    let n = syntax::parse_number_list(s);
    let first = *n.first()?;
    Some(match kind {
        TransformKind::Scale => [first, n.get(1).copied().unwrap_or(first), 0.0],
        _ => [
            first,
            n.get(1).copied().unwrap_or(0.0),
            n.get(2).copied().unwrap_or(0.0),
        ],
    })
}

/// A number value of a non-transform target.
pub(crate) fn number_value(target: AnimTarget, s: &str) -> Option<[f32; 3]> {
    let v = match target {
        AnimTarget::Opacity | AnimTarget::FillOpacity | AnimTarget::StrokeOpacity => {
            syntax::parse_opacity(s)?
        }
        _ => syntax::parse_length(s)?.n,
    };
    Some([v, 0.0, 0.0])
}

pub(crate) fn color_value(s: &str) -> Option<Color> {
    parse_color(s)
}

/// The `keySplines` list: four numbers a step.
pub(crate) fn splines(s: Option<&str>) -> Vec<[f32; 4]> {
    let Some(s) = s else { return Vec::new() };
    s.split(';')
        .filter_map(|part| {
            let n = syntax::parse_number_list(part);
            (n.len() == 4).then(|| [n[0], n[1], n[2], n[3]])
        })
        .collect()
}

/// The `keyTimes` list, kept only when it starts at 0, rises, and (but for
/// steps) ends at 1.
pub(crate) fn key_times(s: Option<&str>, mode: CalcMode, values: usize) -> Vec<f32> {
    let Some(s) = s else { return Vec::new() };
    let t: Vec<f32> = s.split(';').filter_map(|v| v.trim().parse().ok()).collect();
    let rises = t.windows(2).all(|w| w[0] <= w[1]);
    let ends = mode == CalcMode::Discrete || t.last() == Some(&1.0);
    if t.len() == values && t.first() == Some(&0.0) && rises && ends {
        t
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(v: &[f32]) -> AnimValues {
        AnimValues::Numbers(v.iter().map(|&x| [x, 0.0, 0.0]).collect())
    }

    fn anim(values: AnimValues) -> Animation {
        Animation {
            target: AnimTarget::Opacity,
            values,
            key_times: Vec::new(),
            key_splines: Vec::new(),
            mode: CalcMode::Linear,
            begin: 1.0,
            dur: 2.0,
            repeat: 1.0,
            repeat_dur: None,
            freeze: false,
            additive: false,
        }
    }

    #[test]
    fn it_runs_from_its_begin_for_its_duration_and_holds_when_frozen() {
        let a = anim(numbers(&[0.0, 1.0]));
        assert_eq!(a.number(0.5), None);
        assert_eq!(a.number(1.0), Some(0.0));
        assert_eq!(a.number(2.0), Some(0.5));
        assert_eq!(a.number(3.5), None, "removed once it ends");
        let frozen = Animation {
            freeze: true,
            ..a.clone()
        };
        assert_eq!(frozen.number(9.0), Some(1.0));
        let looping = Animation {
            repeat: f32::INFINITY,
            ..a
        };
        assert_eq!(
            looping.number(4.0),
            Some(0.5),
            "a second into its second run"
        );
    }

    #[test]
    fn steps_key_times_and_splines_shape_the_way() {
        let mut a = anim(numbers(&[0.0, 10.0, 20.0]));
        a.begin = 0.0;
        a.mode = CalcMode::Discrete;
        assert_eq!(a.number(0.5), Some(0.0));
        assert_eq!(a.number(0.7), Some(10.0));
        a.mode = CalcMode::Linear;
        a.key_times = vec![0.0, 0.8, 1.0];
        assert_eq!(a.number(0.8), Some(5.0), "half way to 0.8 of the run");
        a.key_times.clear();
        a.mode = CalcMode::Spline;
        a.key_splines = vec![[0.0, 0.0, 1.0, 1.0], [0.42, 0.0, 1.0, 1.0]];
        let linear = a.number(0.5).unwrap();
        assert!((linear - 5.0).abs() < 1e-3, "{linear}");
        let eased = a.number(1.5).unwrap();
        assert!(eased > 10.0 && eased < 15.0, "eased in: {eased}");
    }

    #[test]
    fn colors_paths_and_transforms_move_between_their_values() {
        let mut c = anim(AnimValues::Colors(vec![
            Color::rgb(0, 0, 0),
            Color::rgb(255, 0, 100),
        ]));
        c.begin = 0.0;
        assert_eq!(c.color(1.0), Some(Color::rgb(128, 0, 50)));
        let square = |s: f32| {
            let mut p = PathData::new();
            p.move_to(0.0, 0.0);
            p.line_to(s, 0.0);
            p.line_to(s, s);
            p.close();
            Arc::new(p)
        };
        let mut d = anim(AnimValues::Paths(vec![square(10.0), square(20.0)]));
        d.begin = 0.0;
        let mid = d.path(1.0).unwrap();
        assert_eq!(mid.segments()[1], Segment::LineTo(Vec2::new(15.0, 0.0)));
        let mut r = anim(AnimValues::Numbers(vec![
            [0.0, 5.0, 5.0],
            [180.0, 5.0, 5.0],
        ]));
        r.target = AnimTarget::Transform(TransformKind::Rotate);
        r.begin = 0.0;
        let turned = r.transform(2.0 - 1e-6).unwrap_or(Affine2::IDENTITY);
        let p = turned.transform_point(Vec2::new(10.0, 5.0));
        assert!(
            (p.x - 0.0).abs() < 1e-2 && (p.y - 5.0).abs() < 1e-2,
            "{p:?}"
        );
    }

    #[test]
    fn clock_values_and_begin_lists_read() {
        assert_eq!(clock("2s"), Some(2.0));
        assert_eq!(clock("250ms"), Some(0.25));
        assert_eq!(clock("1:30"), Some(90.0));
        assert_eq!(clock("indefinite"), None);
        assert_eq!(begin(Some("click; 3s; 1s")), 1.0);
        assert_eq!(begin(Some("indefinite")), f32::INFINITY);
        assert_eq!(begin(None), 0.0);
    }
}
