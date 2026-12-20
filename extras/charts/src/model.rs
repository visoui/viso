//! What a chart shows, worked out from its data: its scales, its axis
//! labels, the plot's layers, the values at each place along `x` a readout
//! reads, the parts of a round chart or a funnel, and what a view of part
//! of the data frames.

use std::sync::Arc;

use viso_ui::{
    CandleShape, Plot, PlotBand, PlotBar, PlotBubble, PlotCandle, PlotGrid, PlotGuide, PlotLayer,
    PlotView, PlotWedge, Point, Rgba,
};

use crate::scale::{Ticks, nice, within};
use crate::series::Series;
use crate::style::ChartStyle;

/// What a chart draws its series as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    Line,
    Area,
    Bar,
    Scatter,
    /// Candles: a body from the open to the close over a wick.
    Candlestick,
    /// Candles as a stroke from the low to the high, the open and the
    /// close ticks off it.
    Ohlc,
    /// Dots sized by a third value.
    Bubble,
    /// Wedges of a whole.
    Pie,
    /// A pie with a hole, its total in the middle.
    Donut,
    /// A ring per part, each arc its part's share of a full turn.
    RadialBar,
    /// Bands stacked down, each as wide as its part against the widest.
    Funnel,
    /// A face per series over a web of named spokes.
    Radar,
}

impl ChartKind {
    /// Whether it plots against an `x` and a `y` axis.
    pub(crate) fn is_cartesian(self) -> bool {
        !self.is_parts() && self != ChartKind::Radar
    }

    /// Whether each series is a part of a whole.
    pub(crate) fn is_parts(self) -> bool {
        matches!(
            self,
            ChartKind::Pie | ChartKind::Donut | ChartKind::RadialBar | ChartKind::Funnel
        )
    }

    /// Whether it is drawn round, about its middle.
    pub(crate) fn is_round(self) -> bool {
        matches!(
            self,
            ChartKind::Pie | ChartKind::Donut | ChartKind::RadialBar | ChartKind::Radar
        )
    }

    /// Whether its series of candles draw as candles.
    pub(crate) fn has_candles(self) -> bool {
        matches!(self, ChartKind::Candlestick | ChartKind::Ohlc)
    }

    /// Whether it reads the nearest dot rather than a place along `x`.
    pub(crate) fn is_dotted(self) -> bool {
        matches!(self, ChartKind::Scatter | ChartKind::Bubble)
    }

    /// Whether its places along `x` are bands.
    fn is_banded(self) -> bool {
        matches!(
            self,
            ChartKind::Bar | ChartKind::Candlestick | ChartKind::Ohlc
        )
    }
}

/// What a model is worked out from.
pub(crate) struct Spec<'a> {
    pub kind: ChartKind,
    pub series: &'a [Series],
    pub categories: Option<&'a [String]>,
    pub hidden: &'a [bool],
    pub stacked: bool,
    pub smooth: bool,
    pub trend: bool,
    pub y_range: Option<(f64, f64)>,
    pub style: &'a ChartStyle,
    pub max_x_labels: usize,
    pub x_format: &'a dyn Fn(f64) -> String,
    pub y_format: &'a dyn Fn(f64, f64) -> String,
}

/// A label along the `x` axis: centered at `center`, `width` wide, both
/// fractions of the plot's width.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AxisLabel {
    pub center: f32,
    pub width: f32,
    pub text: String,
}

/// A series shown, and its value at each station: the value read, and
/// where its mark sits in the plot.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Column {
    pub series: usize,
    pub at: Vec<Option<(f64, Point)>>,
}

/// A dot of a scatter or a bubble chart: its `x` and `y`, its place in the
/// plot, its size (a bubble's) and its radius in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Dot {
    pub x: f64,
    pub y: f64,
    pub at: Point,
    pub size: Option<f64>,
    pub radius: f32,
}

/// A scatter or bubble series shown: its index, and its dots in order of
/// `x`.
pub(crate) type Scatter = (usize, Vec<Dot>);

/// A part of a round chart or a funnel: its series and value, its share
/// (of the total for a pie, of a full turn for a radial bar, of the first
/// stage for a funnel), the wedge or band drawing it, and where it is —
/// turns clockwise from the top and fractions of the radius, for a round
/// one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Part {
    pub series: usize,
    pub value: f64,
    pub share: f64,
    pub shape: usize,
    pub start: f32,
    pub end: f32,
    pub inner: f32,
    pub outer: f32,
}

/// A series' trend: the line of least squares through its values.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Trend {
    pub series: usize,
    pub slope: f64,
    pub intercept: f64,
}

/// A chart's data worked out.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Model {
    pub kind: ChartKind,
    /// Whether `x` is a run of categories (bands) rather than numbers.
    pub categorical: bool,
    /// The places along `x` a readout stops at, where each falls in the
    /// plot, and how each is labelled; a radar's spokes.
    pub stations: Vec<f32>,
    pub station_labels: Labels,
    pub y: Ticks,
    pub y_labels: Vec<String>,
    pub x_labels: Vec<AxisLabel>,
    /// The round ticks along a numeric `x`.
    pub x_ticks: Option<Ticks>,
    /// The lowest and the highest value shown at each station, for fitting
    /// `y` to a view.
    pub extents: Vec<(f64, f64)>,
    /// The series shown, by station; for a scatter, their dots, and the
    /// widest dot's radius.
    pub columns: Vec<Column>,
    pub scatter: Vec<Scatter>,
    pub widest_dot: f32,
    /// The parts shown, for a round chart or a funnel.
    pub parts: Vec<Part>,
    /// Their total, for a pie or a donut.
    pub total: f64,
    /// How far a round figure stands in from its box, in points.
    pub inset: f32,
    pub trends: Vec<Trend>,
    pub plot: Plot,
}

impl Model {
    /// The color series `index` is drawn in.
    pub fn color(series: &[Series], style: &ChartStyle, index: usize) -> Rgba {
        series[index].color.unwrap_or_else(|| style.color(index))
    }

    /// The band a category station spans, as fractions of the plot's width.
    pub fn band(&self, station: usize) -> (f32, f32) {
        let n = self.stations.len().max(1) as f32;
        (station as f32 / n, (station + 1) as f32 / n)
    }

    /// An empty model of `kind`, before its data is worked out.
    pub fn empty(kind: ChartKind) -> Model {
        Model {
            kind,
            categorical: false,
            stations: Vec::new(),
            station_labels: Labels::Named(Vec::new()),
            y: nice(0.0, 1.0, 5),
            y_labels: Vec::new(),
            x_labels: Vec::new(),
            x_ticks: None,
            extents: Vec::new(),
            columns: Vec::new(),
            scatter: Vec::new(),
            widest_dot: 0.0,
            parts: Vec::new(),
            total: 0.0,
            inset: 0.0,
            trends: Vec::new(),
            plot: Plot::default(),
        }
    }
}

fn faint(color: Rgba, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..color }
}

/// The line of least squares through `points`, as its slope and its
/// intercept, if they have two different `x`s.
pub(crate) fn least_squares(
    points: impl Iterator<Item = (f64, f64)> + Clone,
) -> Option<(f64, f64)> {
    let (mut n, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for (x, y) in points.clone() {
        n += 1.0;
        sx += x;
        sy += y;
    }
    if n < 2.0 {
        return None;
    }
    let (mx, my) = (sx / n, sy / n);
    // About the means, so large `x`s (times) lose nothing to cancellation.
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for (x, y) in points {
        sxx += (x - mx) * (x - mx);
        sxy += (x - mx) * (y - my);
    }
    if sxx.is_nan() || sxx <= 0.0 {
        return None;
    }
    let slope = sxy / sxx;
    Some((slope, my - slope * mx))
}

/// A bubble's radius for `size` among sizes `lo..=hi`: its area, not its
/// width, in proportion.
pub(crate) fn bubble_radius(size: f64, lo: f64, hi: f64, r_min: f32, r_max: f32) -> f32 {
    let t = if hi > lo {
        ((size - lo) / (hi - lo)).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };
    (r_min * r_min + t * (r_max * r_max - r_min * r_min)).sqrt()
}

/// `lo..hi` widened by a twelfth each way for a bubble chart, so its
/// outermost bubbles are not cut off at the edge, where half of one would
/// read as a smaller size.
fn room_for_bubbles(kind: ChartKind, lo: f64, hi: f64) -> (f64, f64) {
    if kind != ChartKind::Bubble {
        return (lo, hi);
    }
    let pad = (hi - lo).max(hi.abs().max(lo.abs()) * 1e-6).max(1e-9) / 12.0;
    (lo - pad, hi + pad)
}

fn line_height(style: &ChartStyle) -> f32 {
    (style.font_size * 1.4).round()
}

pub(crate) fn model(spec: &Spec<'_>) -> Model {
    if spec.kind.is_parts() {
        parts_model(spec)
    } else if spec.kind == ChartKind::Radar {
        radar_model(spec)
    } else {
        cartesian(spec)
    }
}

fn shown(spec: &Spec<'_>) -> Vec<usize> {
    (0..spec.series.len())
        .filter(|&i| !spec.hidden.get(i).copied().unwrap_or(false))
        .collect()
}

fn cartesian(spec: &Spec<'_>) -> Model {
    let style = spec.style;
    let shown = shown(spec);
    let kind = spec.kind;
    let categorical = spec.categories.is_some() || kind.is_banded();
    let stacked = spec.stacked && matches!(kind, ChartKind::Area | ChartKind::Bar);
    let candle_of = |i: usize| -> Option<&[crate::series::Candle]> {
        if kind.has_candles() {
            spec.series[i].candles.as_deref()
        } else {
            None
        }
    };

    // The stations along x, raw.
    let (station_x, x_ticks): (Vec<f64>, Option<Ticks>) = if categorical {
        let n = spec.categories.map(|c| c.len()).unwrap_or_else(|| {
            spec.series
                .iter()
                .map(|s| s.points.len())
                .max()
                .unwrap_or(0)
        });
        ((0..n).map(|i| i as f64).collect(), None)
    } else {
        let mut xs: Vec<f64> = shown
            .iter()
            .flat_map(|&i| spec.series[i].points.iter().map(|p| p.0))
            .filter(|x| x.is_finite())
            .collect();
        xs.sort_by(f64::total_cmp);
        xs.dedup();
        let (lo, hi) = (
            xs.first().copied().unwrap_or(0.0),
            xs.last().copied().unwrap_or(1.0),
        );
        let ticks = if kind.is_dotted() {
            let (lo, hi) = room_for_bubbles(kind, lo, hi);
            nice(lo, hi, 5)
        } else {
            within(lo, hi, 5)
        };
        (xs, Some(ticks))
    };
    let n = station_x.len();
    let ux = |x: f64| -> f32 {
        match &x_ticks {
            Some(t) => t.unit(x),
            None => ((x + 0.5) / n.max(1) as f64) as f32,
        }
    };
    let stations: Vec<f32> = station_x.iter().map(|&x| ux(x)).collect();

    // Each shown series' value at each station.
    let value_at = |series: &Series, k: usize| -> Option<f64> {
        let v = if categorical {
            series.points.get(k).map(|p| p.1)
        } else {
            let x = station_x[k];
            series
                .points
                .binary_search_by(|p| p.0.total_cmp(&x))
                .ok()
                .map(|i| series.points[i].1)
        };
        v.filter(|v| v.is_finite())
    };
    let raw: Vec<Vec<Option<f64>>> = if kind.is_dotted() {
        vec![Vec::new(); shown.len()]
    } else {
        shown
            .iter()
            .map(|&i| (0..n).map(|k| value_at(&spec.series[i], k)).collect())
            .collect()
    };
    // Stacked, where each series' mark ends and starts.
    let mut tops = vec![vec![None; n]; shown.len()];
    let mut bases = vec![vec![0.0; n]; shown.len()];
    if stacked {
        let (mut up, mut down) = (vec![0.0; n], vec![0.0; n]);
        for (j, values) in raw.iter().enumerate() {
            for k in 0..n {
                let v = values[k].unwrap_or(0.0);
                let under = if v < 0.0 && kind == ChartKind::Bar {
                    &mut down
                } else {
                    &mut up
                };
                bases[j][k] = under[k];
                under[k] += v;
                tops[j][k] = values[k].map(|_| under[k]);
            }
        }
    } else {
        tops = raw.clone();
    }

    // The lowest and highest value shown at each station.
    let mut extents =
        vec![(f64::INFINITY, f64::NEG_INFINITY); if kind.is_dotted() { 0 } else { n }];
    for (j, &i) in shown.iter().enumerate() {
        if kind.is_dotted() {
            break;
        }
        let candles = candle_of(i);
        for (k, e) in extents.iter_mut().enumerate() {
            let mut take = |v: f64| {
                e.0 = e.0.min(v);
                e.1 = e.1.max(v);
            };
            match candles.and_then(|c| c.get(k)).filter(|c| c.is_finite()) {
                Some(c) => {
                    take(c.low);
                    take(c.high);
                }
                None if candles.is_some() => {}
                None => {
                    if let Some(t) = tops[j][k] {
                        take(t);
                        if stacked {
                            take(bases[j][k]);
                        }
                    }
                }
            }
        }
    }

    // Each shown series' trend, in the data's own terms.
    let mut trends = Vec::new();
    if spec.trend && !stacked {
        for (j, &i) in shown.iter().enumerate() {
            let s = &spec.series[i];
            let fit = if kind.is_dotted() || !categorical {
                let pts = s
                    .points
                    .iter()
                    .copied()
                    .filter(|p| p.0.is_finite() && p.1.is_finite());
                least_squares(pts)
            } else {
                let pts = raw[j]
                    .iter()
                    .enumerate()
                    .filter_map(|(k, v)| v.map(|v| (k as f64, v)));
                least_squares(pts)
            };
            if let Some((slope, intercept)) = fit {
                trends.push(Trend {
                    series: i,
                    slope,
                    intercept,
                });
            }
        }
    }
    // Where each trend starts and ends along x: the series' first and last
    // place.
    let trend_ends = |t: &Trend| -> Option<(f64, f64)> {
        let s = &spec.series[t.series];
        if categorical && !kind.is_dotted() {
            let j = shown.iter().position(|&i| i == t.series)?;
            let first = raw[j].iter().position(Option::is_some)?;
            let last = raw[j].iter().rposition(Option::is_some)?;
            Some((first as f64, last as f64))
        } else {
            let mut xs = s.points.iter().filter(|p| p.1.is_finite()).map(|p| p.0);
            let first = xs.next()?;
            Some((first, xs.next_back().unwrap_or(first)))
        }
    };

    // The y domain.
    let mut ys: Vec<f64> = if kind.is_dotted() {
        shown
            .iter()
            .flat_map(|&i| spec.series[i].points.iter().map(|p| p.1))
            .filter(|y| y.is_finite())
            .collect()
    } else {
        extents
            .iter()
            .filter(|e| e.0 <= e.1)
            .flat_map(|e| [e.0, e.1])
            .collect()
    };
    for t in &trends {
        if let Some((a, b)) = trend_ends(t) {
            ys.extend(
                [a, b]
                    .map(|x| t.intercept + t.slope * x)
                    .into_iter()
                    .filter(|y| y.is_finite()),
            );
        }
    }
    if matches!(kind, ChartKind::Bar | ChartKind::Area) {
        ys.push(0.0);
    }
    let (lo, hi) = spec.y_range.unwrap_or_else(|| {
        let lo = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if lo.is_finite() {
            room_for_bubbles(kind, lo, hi)
        } else {
            (0.0, 1.0)
        }
    });
    let y = nice(lo, hi, 5);
    let uy = |v: f64| y.unit(v);
    let base = uy(0.0f64.clamp(y.lo, y.hi));

    // Bubbles' sizes, across every shown series.
    let (size_lo, size_hi) = shown
        .iter()
        .filter_map(|&i| spec.series[i].sizes.as_ref())
        .flatten()
        .filter(|s| s.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &s| {
            (lo.min(s), hi.max(s))
        });

    // The layers.
    let mut layers = Vec::new();
    let mut columns = Vec::new();
    let mut scatter = Vec::new();
    let mut bars = Vec::new();
    let count = shown.len();
    for (j, &i) in shown.iter().enumerate() {
        let series = &spec.series[i];
        let color = Model::color(spec.series, style, i);
        let at: Vec<Option<(f64, Point)>> = if kind.is_dotted() {
            Vec::new()
        } else {
            (0..n)
                .map(|k| {
                    let v = raw[j][k]?;
                    let top = tops[j][k].unwrap_or(v);
                    Some((v, Point::new(stations[k], uy(top))))
                })
                .collect()
        };
        match kind {
            ChartKind::Candlestick | ChartKind::Ohlc if candle_of(i).is_some() => {
                let candles = candle_of(i).unwrap_or(&[]);
                let candles: Arc<[PlotCandle]> = candles
                    .iter()
                    .take(n)
                    .enumerate()
                    .map(|(k, c)| PlotCandle {
                        x: stations[k],
                        open: uy(c.open),
                        high: uy(c.high),
                        low: uy(c.low),
                        close: uy(c.close),
                    })
                    .collect();
                layers.push(PlotLayer::Candles {
                    candles,
                    slot: 1.0 / n.max(1) as f32,
                    max_width: style.bar_width,
                    up: style.up,
                    down: style.down,
                    shape: if kind == ChartKind::Ohlc {
                        CandleShape::Ticks
                    } else {
                        CandleShape::Body
                    },
                });
            }
            ChartKind::Line | ChartKind::Area | ChartKind::Candlestick | ChartKind::Ohlc => {
                let points: Arc<[Point]> = if categorical || stacked {
                    (0..n)
                        .map(|k| Point::new(stations[k], tops[j][k].map_or(f32::NAN, uy)))
                        .collect()
                } else {
                    series
                        .points
                        .iter()
                        .map(|&(x, v)| {
                            Point::new(ux(x), if v.is_finite() { uy(v) } else { f32::NAN })
                        })
                        .collect()
                };
                if kind != ChartKind::Area {
                    layers.push(PlotLayer::Line {
                        points,
                        color,
                        width: style.line_width,
                        smooth: spec.smooth,
                    });
                } else {
                    let bottom = stacked.then(|| {
                        (0..n)
                            .map(|k| Point::new(stations[k], uy(bases[j][k])))
                            .collect::<Arc<[Point]>>()
                    });
                    let alpha = if stacked {
                        style.area_alpha * 2.5
                    } else {
                        style.area_alpha
                    };
                    layers.push(PlotLayer::Area {
                        top: points,
                        bottom,
                        base,
                        fill: faint(color, alpha),
                        line: Some((color, style.line_width)),
                        smooth: spec.smooth,
                    });
                }
            }
            ChartKind::Bar => {
                for k in 0..n {
                    let Some(v) = raw[j][k] else {
                        continue;
                    };
                    let (x0, x1) = (k as f32 / n as f32, (k + 1) as f32 / n as f32);
                    let pad = (x1 - x0) * 0.1;
                    let (y0, y1) = if stacked {
                        (uy(bases[j][k]), uy(bases[j][k] + v))
                    } else {
                        (base, uy(v))
                    };
                    bars.push((
                        k,
                        v,
                        PlotBar {
                            x0: x0 + pad,
                            x1: x1 - pad,
                            y0,
                            y1,
                            color,
                            round: !stacked,
                            slot: if stacked { 0 } else { j as u16 },
                            slots: if stacked { 1 } else { count as u16 },
                        },
                    ));
                }
            }
            ChartKind::Scatter | ChartKind::Bubble => {
                let sizes = series
                    .sizes
                    .as_deref()
                    .filter(|_| kind == ChartKind::Bubble);
                let dots: Vec<Dot> = series
                    .points
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| p.0.is_finite() && p.1.is_finite())
                    .map(|(k, &(x, v))| {
                        let size = sizes
                            .and_then(|s| s.get(k).copied())
                            .filter(|s| s.is_finite());
                        let radius = match (kind, size) {
                            (ChartKind::Bubble, Some(s)) => bubble_radius(
                                s,
                                size_lo,
                                size_hi,
                                style.bubble_min,
                                style.bubble_max,
                            ),
                            (ChartKind::Bubble, None) => style.bubble_min,
                            _ => style.dot_radius,
                        };
                        Dot {
                            x,
                            y: v,
                            at: Point::new(ux(x), uy(v)),
                            size,
                            radius,
                        }
                    })
                    .collect();
                if kind == ChartKind::Bubble {
                    // The largest under the smallest, so every bubble shows.
                    let mut drawn: Vec<PlotBubble> = dots
                        .iter()
                        .map(|d| PlotBubble {
                            at: d.at,
                            radius: d.radius,
                        })
                        .collect();
                    drawn.sort_by(|a, b| b.radius.total_cmp(&a.radius));
                    layers.push(PlotLayer::Bubbles {
                        bubbles: drawn.into(),
                        fill: faint(color, style.bubble_alpha),
                        line: color,
                    });
                } else {
                    layers.push(PlotLayer::Dots {
                        points: dots.iter().map(|d| d.at).collect(),
                        radius: style.dot_radius,
                        color,
                        ring: Some(style.surface),
                    });
                }
                scatter.push((i, dots));
            }
            _ => {}
        }
        if !kind.is_dotted() {
            columns.push(Column { series: i, at });
        }
    }
    if kind == ChartKind::Bar {
        if stacked {
            // The outermost segment each way of each band is rounded.
            for k in 0..n {
                for up in [true, false] {
                    let last = bars
                        .iter()
                        .rposition(|(b, v, _)| *b == k && (*v >= 0.0) == up && *v != 0.0);
                    if let Some(last) = last {
                        bars[last].2.round = true;
                    }
                }
            }
        }
        layers.push(PlotLayer::Bars {
            bars: bars.into_iter().map(|b| b.2).collect(),
            base,
            radius: style.bar_radius,
            max_width: style.bar_width,
            gap: style.gap,
        });
    }
    for t in &trends {
        let Some((a, b)) = trend_ends(t) else {
            continue;
        };
        let at = |x: f64| Point::new(ux(x), uy(t.intercept + t.slope * x));
        layers.push(PlotLayer::Segment {
            from: at(a),
            to: at(b),
            color: faint(Model::color(spec.series, style, t.series), 0.85),
            width: (style.line_width * 0.75).max(1.0),
            dash: Some(style.trend_dash),
        });
    }

    // The axes.
    let y_labels = y
        .values
        .iter()
        .map(|&v| (spec.y_format)(v, y.step))
        .collect();
    let station_labels = match spec.categories {
        Some(c) => Labels::Named(c.to_vec()),
        None if categorical => {
            // Candles at their own x are labelled with it.
            let xs = shown
                .first()
                .map(|&i| &spec.series[i].points)
                .filter(|p| p.len() >= n);
            match xs {
                Some(p) => Labels::At(p[..n].iter().map(|&(x, _)| x).collect()),
                None => Labels::At(station_x),
            }
        }
        None => Labels::At(station_x),
    };
    let x_labels = match &x_ticks {
        None => band_labels(
            &stations,
            &station_labels,
            0,
            n,
            spec.max_x_labels,
            PlotView::FULL,
            spec.x_format,
        ),
        Some(t) => tick_labels(t, t, PlotView::FULL, spec.x_format),
    };
    let grid = PlotGrid {
        rows: y.values.iter().map(|&v| uy(v)).collect(),
        columns: Arc::from([]),
        color: style.grid,
        axis: (y.lo <= 0.0 && y.hi >= 0.0).then_some((base, style.baseline)),
    };
    Model {
        kind,
        categorical,
        stations,
        station_labels,
        y,
        y_labels,
        x_labels,
        x_ticks,
        extents,
        widest_dot: scatter
            .iter()
            .flat_map(|s| s.1.iter())
            .fold(0.0, |m, d| m.max(d.radius)),
        columns,
        scatter,
        parts: Vec::new(),
        total: 0.0,
        inset: 0.0,
        trends,
        plot: Plot {
            grid,
            layers: layers.into(),
            ..Plot::default()
        },
    }
}

/// How each station along `x` is labelled.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Labels {
    /// By name: a category, a series, a spoke.
    Named(Vec<String>),
    /// By the station's `x`, written only when a label shows it.
    At(Vec<f64>),
}

impl Labels {
    pub(crate) fn len(&self) -> usize {
        match self {
            Labels::Named(names) => names.len(),
            Labels::At(xs) => xs.len(),
        }
    }

    /// Station `k`'s label, an `x` written with `format`.
    pub(crate) fn get(&self, k: usize, format: &dyn Fn(f64) -> String) -> Option<String> {
        match self {
            Labels::Named(names) => names.get(k).cloned(),
            Labels::At(xs) => xs.get(k).map(|&x| format(x)),
        }
    }

    /// Every station's label.
    pub(crate) fn all(&self, format: &dyn Fn(f64) -> String) -> Vec<String> {
        (0..self.len())
            .filter_map(|k| self.get(k, format))
            .collect()
    }
}

/// Labels for bands `from..to` of `stations`, every few so no more than
/// `max` show, at multiples of the step so a pan keeps them where they are,
/// placed through `view`.
fn band_labels(
    stations: &[f32],
    labels: &Labels,
    from: usize,
    to: usize,
    max: usize,
    view: PlotView,
    format: &dyn Fn(f64) -> String,
) -> Vec<AxisLabel> {
    let n = stations.len();
    let every = (to - from).div_ceil(max.max(1)).max(1);
    let scale = 1.0 / (view.x1 - view.x0).max(f32::MIN_POSITIVE);
    (from.div_ceil(every) * every..to)
        .step_by(every)
        .map(|k| AxisLabel {
            center: view.across(stations[k]),
            width: every as f32 / n as f32 * scale,
            text: labels.get(k, format).unwrap_or_default(),
        })
        .collect()
}

/// Labels at the round values of `ticks` (within the domain `domain`
/// spans), placed through `view`.
fn tick_labels(
    ticks: &Ticks,
    domain: &Ticks,
    view: PlotView,
    format: &dyn Fn(f64) -> String,
) -> Vec<AxisLabel> {
    let span = (domain.hi - domain.lo).max(f64::MIN_POSITIVE);
    let width = (ticks.step / span) as f32 / (view.x1 - view.x0).max(f32::MIN_POSITIVE);
    ticks
        .values
        .iter()
        .map(|&v| AxisLabel {
            center: view.across(domain.unit(v)),
            width,
            text: format(v),
        })
        .collect()
}

fn parts_model(spec: &Spec<'_>) -> Model {
    let style = spec.style;
    let kind = spec.kind;
    let shown = shown(spec);
    let values: Vec<f64> = shown
        .iter()
        .map(|&i| spec.series[i].first_value())
        .collect();
    let mut parts = Vec::new();
    let mut layers = Vec::new();
    let mut total = 0.0;
    match kind {
        ChartKind::Pie | ChartKind::Donut => {
            // A part worth less than nothing counts as nothing: a whole
            // cannot show a debt as a share of itself.
            total = values.iter().map(|v| v.max(0.0)).sum::<f64>();
            let inner = if kind == ChartKind::Donut {
                style.hole.clamp(0.0, 0.95)
            } else {
                0.0
            };
            let mut wedges = Vec::new();
            let mut acc = 0.0;
            for (&i, &v) in shown.iter().zip(&values) {
                let before = acc;
                acc += v.max(0.0);
                // Both edges from the running total, so the last closes the
                // circle exactly where the first began.
                let (start, end) = if total > 0.0 {
                    ((before / total) as f32, (acc / total) as f32)
                } else {
                    (0.0, 0.0)
                };
                parts.push(Part {
                    series: i,
                    value: v,
                    share: if total > 0.0 { v.max(0.0) / total } else { 0.0 },
                    shape: wedges.len(),
                    start,
                    end,
                    inner,
                    outer: 1.0,
                });
                wedges.push(PlotWedge {
                    start,
                    end,
                    inner,
                    outer: 1.0,
                    color: Model::color(spec.series, style, i),
                });
            }
            layers.push(PlotLayer::Wedges {
                wedges: wedges.into(),
                inset: 0.0,
                gap: style.gap,
                pull: style.pull,
            });
        }
        ChartKind::RadialBar => {
            let top = spec
                .y_range
                .map(|r| r.1)
                .filter(|t| *t > 0.0)
                .unwrap_or_else(|| values.iter().fold(0.0f64, |m, v| m.max(*v)));
            let n = shown.len().max(3) as f32;
            // Rings from the rim in, a fifth of the radius left open.
            let step = 0.8 / n;
            let thick = step * 0.72;
            let mut wedges = Vec::new();
            for (k, (&i, &v)) in shown.iter().zip(&values).enumerate() {
                let outer = 1.0 - k as f32 * step;
                let inner = outer - thick;
                let share = if top > 0.0 {
                    (v / top).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                wedges.push(PlotWedge {
                    start: 0.0,
                    end: 1.0,
                    inner,
                    outer,
                    color: style.track,
                });
                parts.push(Part {
                    series: i,
                    value: v,
                    share,
                    shape: wedges.len(),
                    start: 0.0,
                    end: share as f32,
                    inner,
                    outer,
                });
                wedges.push(PlotWedge {
                    start: 0.0,
                    end: share as f32,
                    inner,
                    outer,
                    color: Model::color(spec.series, style, i),
                });
            }
            layers.push(PlotLayer::Wedges {
                wedges: wedges.into(),
                inset: 0.0,
                gap: 0.0,
                pull: 0.0,
            });
        }
        _ => {
            // A funnel: each band as wide as its stage against the widest,
            // its share what is left of the first stage.
            let widest = values.iter().fold(0.0f64, |m, v| m.max(*v));
            let first = values.first().copied().unwrap_or(0.0);
            let width = |v: f64| -> f32 {
                if widest > 0.0 {
                    (v.max(0.0) / widest) as f32
                } else {
                    0.0
                }
            };
            let mut bands = Vec::new();
            for (k, (&i, &v)) in shown.iter().zip(&values).enumerate() {
                let top = width(v);
                let bottom = values.get(k + 1).map_or(top, |&next| width(next));
                parts.push(Part {
                    series: i,
                    value: v,
                    share: if first > 0.0 { v / first } else { 0.0 },
                    shape: k,
                    start: top,
                    end: bottom,
                    inner: 0.0,
                    outer: 0.0,
                });
                bands.push(PlotBand {
                    top,
                    bottom,
                    color: Model::color(spec.series, style, i),
                });
            }
            layers.push(PlotLayer::Funnel {
                bands: bands.into(),
                gap: style.gap * 2.0,
            });
        }
    }
    let station_labels =
        Labels::Named(shown.iter().map(|&i| spec.series[i].name.clone()).collect());
    Model {
        parts,
        total,
        station_labels,
        plot: Plot {
            layers: layers.into(),
            ..Plot::default()
        },
        ..Model::empty(kind)
    }
}

fn radar_model(spec: &Spec<'_>) -> Model {
    let style = spec.style;
    let shown = shown(spec);
    let n = spec.categories.map(|c| c.len()).unwrap_or_else(|| {
        spec.series
            .iter()
            .map(|s| s.points.len())
            .max()
            .unwrap_or(0)
    });
    let value = |i: usize, k: usize| {
        spec.series[i]
            .points
            .get(k)
            .map(|p| p.1)
            .filter(|v| v.is_finite())
    };
    let max = shown
        .iter()
        .flat_map(|&i| (0..n).filter_map(move |k| value(i, k)))
        .fold(0.0f64, f64::max);
    let top = spec
        .y_range
        .map(|r| r.1)
        .filter(|t| *t > 0.0)
        .unwrap_or(max);
    let y = nice(0.0, if top > 0.0 { top } else { 1.0 }, 4);
    // Room round the web for the spokes' names.
    let inset = line_height(style) + 10.0;
    let mut layers = vec![PlotLayer::Web {
        spokes: n as u16,
        rings: (y.values.len().saturating_sub(1)).max(1) as u16,
        color: style.grid,
        inset,
    }];
    let mut columns = Vec::new();
    for &i in &shown {
        let color = Model::color(spec.series, style, i);
        let at: Vec<Option<(f64, Point)>> = (0..n)
            .map(|k| value(i, k).map(|v| (v, Point::new(k as f32, y.unit(v)))))
            .collect();
        if n >= 3 {
            layers.push(PlotLayer::Radar {
                values: (0..n)
                    .map(|k| value(i, k).map_or(0.0, |v| y.unit(v)))
                    .collect(),
                color,
                fill: faint(color, style.area_alpha * 2.0),
                width: style.line_width,
                inset,
            });
        }
        columns.push(Column { series: i, at });
    }
    let station_labels = Labels::Named(match spec.categories {
        Some(c) => c.to_vec(),
        None => (1..=n).map(|k| k.to_string()).collect(),
    });
    let y_labels = y
        .values
        .iter()
        .map(|&v| (spec.y_format)(v, y.step))
        .collect();
    Model {
        stations: (0..n).map(|k| k as f32 / n.max(1) as f32).collect(),
        station_labels,
        y,
        y_labels,
        columns,
        inset,
        plot: Plot {
            layers: layers.into(),
            ..Plot::default()
        },
        ..Model::empty(ChartKind::Radar)
    }
}

/// A level a guide marks: where in the plot, the value, and whether it is
/// the highest in view (else the lowest).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Guide {
    pub y: f32,
    pub value: f64,
    pub high: bool,
}

/// What a view of part of a chart's data shows: the plot's view and grid,
/// the axes' labels, and the guides.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Framing {
    pub view: PlotView,
    pub grid: PlotGrid,
    pub y_labels: Vec<String>,
    pub x_labels: Vec<AxisLabel>,
    pub guides: Vec<Guide>,
}

impl Framing {
    /// The plot's guides, drawn in the style's rising and falling colors.
    pub fn plot_guides(&self, style: &ChartStyle) -> Arc<[PlotGuide]> {
        self.guides
            .iter()
            .map(|g| PlotGuide {
                y: g.y,
                color: if g.high { style.up } else { style.down },
                dash: style.guide_dash,
            })
            .collect()
    }
}

/// What a view of `x0..x1` of the plot frames.
pub(crate) struct Window<'a> {
    pub x0: f32,
    pub x1: f32,
    /// Fit `y` to what is in view (else keep the whole data's).
    pub fit_y: bool,
    pub guides: bool,
    pub style: &'a ChartStyle,
    pub max_x_labels: usize,
    pub x_format: &'a dyn Fn(f64) -> String,
    pub y_format: &'a dyn Fn(f64, f64) -> String,
}

/// The stations `lo..hi` whose places fall within `x0..=x1`.
pub(crate) fn stations_in(stations: &[f32], x0: f32, x1: f32) -> (usize, usize) {
    let pad = (x1 - x0) * 1e-4;
    (
        stations.partition_point(|&s| s < x0 - pad),
        stations.partition_point(|&s| s <= x1 + pad),
    )
}

/// Frame `model` for the view `window` asks: the whole of it, or a part
/// with `y` fitted to what is in view and the axes labelled to match.
pub(crate) fn frame(model: &Model, window: &Window<'_>) -> Framing {
    let style = window.style;
    let full = window.x0 <= 0.0 && window.x1 >= 1.0;
    let (x0, x1) = if full {
        (0.0, 1.0)
    } else {
        (window.x0, window.x1)
    };
    // The lowest and highest value in view.
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    if window.guides || (window.fit_y && !full) {
        if model.kind.is_dotted() {
            for (_, dots) in &model.scatter {
                let a = dots.partition_point(|d| d.at.x < x0);
                let b = dots.partition_point(|d| d.at.x <= x1);
                for d in &dots[a..b] {
                    lo = lo.min(d.y);
                    hi = hi.max(d.y);
                }
            }
        } else {
            let (a, b) = stations_in(&model.stations, x0, x1);
            for e in &model.extents[a.min(model.extents.len())..b.min(model.extents.len())] {
                lo = lo.min(e.0);
                hi = hi.max(e.1);
            }
        }
    }
    let y = if window.fit_y && !full && lo <= hi {
        let (mut flo, mut fhi) = (lo, hi);
        if matches!(model.kind, ChartKind::Bar | ChartKind::Area) {
            flo = flo.min(0.0);
            fhi = fhi.max(0.0);
        }
        nice(flo, fhi, 5)
    } else {
        model.y.clone()
    };
    let unit = |v: f64| model.y.unit(v);
    let view = PlotView {
        x0,
        x1,
        y0: if y == model.y { 0.0 } else { unit(y.lo) },
        y1: if y == model.y { 1.0 } else { unit(y.hi) },
    };
    let base = unit(0.0f64.clamp(model.y.lo, model.y.hi));
    let grid = PlotGrid {
        rows: y.values.iter().map(|&v| unit(v)).collect(),
        columns: Arc::from([]),
        color: style.grid,
        axis: (y.lo <= 0.0 && y.hi >= 0.0).then_some((base, style.baseline)),
    };
    let y_labels = if y == model.y {
        model.y_labels.clone()
    } else {
        y.values
            .iter()
            .map(|&v| (window.y_format)(v, y.step))
            .collect()
    };
    let x_labels = if full {
        model.x_labels.clone()
    } else {
        match &model.x_ticks {
            None => {
                let (a, b) = stations_in(&model.stations, x0, x1);
                band_labels(
                    &model.stations,
                    &model.station_labels,
                    a,
                    b,
                    window.max_x_labels,
                    view,
                    window.x_format,
                )
            }
            Some(t) => {
                let at = |u: f32| t.lo + f64::from(u) * (t.hi - t.lo);
                // A hair wider, so a tick on an edge the view's `f32`s
                // round past still shows.
                let eps = (t.hi - t.lo) * 1e-6;
                let ticks = within(at(x0) - eps, at(x1) + eps, 5);
                tick_labels(&ticks, t, view, window.x_format)
            }
        }
    };
    let guides = if window.guides && lo <= hi {
        vec![
            Guide {
                y: unit(hi),
                value: hi,
                high: true,
            },
            Guide {
                y: unit(lo),
                value: lo,
                high: false,
            },
        ]
    } else {
        Vec::new()
    };
    Framing {
        view,
        grid,
        y_labels,
        x_labels,
        guides,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scale::{format_tick, format_value};
    use crate::series::{Candle, parts, series, series_ohlc, series_sized, series_xy};

    fn spec<'a>(
        kind: ChartKind,
        series: &'a [Series],
        hidden: &'a [bool],
        stacked: bool,
        style: &'a ChartStyle,
    ) -> Spec<'a> {
        Spec {
            kind,
            series,
            categories: None,
            hidden,
            stacked,
            smooth: false,
            trend: false,
            y_range: None,
            style,
            max_x_labels: 12,
            x_format: &format_value,
            y_format: &format_tick,
        }
    }

    fn window(style: &ChartStyle, x0: f32, x1: f32, guides: bool) -> Window<'_> {
        Window {
            x0,
            x1,
            fit_y: true,
            guides,
            style,
            max_x_labels: 12,
            x_format: &format_value,
            y_format: &format_tick,
        }
    }

    #[test]
    fn bars_group_by_band_and_stack_rounding_the_outer_segment() {
        let style = ChartStyle::light();
        let data = [series("a", [3.0, 5.0]), series("b", [2.0, -1.0])];
        let m = model(&spec(ChartKind::Bar, &data, &[], false, &style));
        assert!(m.categorical);
        assert_eq!(m.stations, [0.25, 0.75]);
        assert_eq!((m.y.lo, m.y.hi), (-1.0, 5.0));
        let PlotLayer::Bars { bars, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        assert_eq!(bars.len(), 4);
        assert_eq!((bars[0].slot, bars[0].slots), (0, 2));
        assert_eq!((bars[2].slot, bars[2].slots), (1, 2));
        assert!(bars.iter().all(|b| b.round));

        let m = model(&spec(ChartKind::Bar, &data, &[], true, &style));
        let PlotLayer::Bars { bars, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        // Band 0: a (0..3) then b (3..5); band 1: a up to 5, b down to -1.
        assert_eq!((m.y.lo, m.y.hi), (-1.0, 5.0), "the stacks top and bottom");
        assert!(!bars[0].round && bars[2].round, "only the outer segment");
        assert!(bars[1].round && bars[3].round, "each way");
        assert_eq!(m.columns[1].at[0].map(|c| c.0), Some(2.0), "the value read");
    }

    #[test]
    fn a_hidden_series_leaves_the_domain_and_keeps_its_color() {
        let style = ChartStyle::light();
        let data = [series("a", [1.0, 2.0]), series("b", [100.0, 200.0])];
        let m = model(&spec(ChartKind::Line, &data, &[true, false], false, &style));
        assert_eq!(m.columns.len(), 1);
        assert_eq!(m.columns[0].series, 1);
        let PlotLayer::Line { color, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        assert_eq!(*color, style.color(1));
        assert!(m.y.lo >= 100.0 - 20.0, "{:?}", m.y);
    }

    #[test]
    fn numeric_x_reads_values_at_each_x_any_series_has() {
        let style = ChartStyle::light();
        let data = [
            series_xy("a", [(0.0, 1.0), (10.0, 3.0)]),
            series_xy("b", [(5.0, 2.0), (10.0, 4.0)]),
        ];
        let m = model(&spec(ChartKind::Line, &data, &[], false, &style));
        assert!(!m.categorical);
        assert_eq!(m.stations, [0.0, 0.5, 1.0]);
        assert_eq!(m.columns[0].at[1], None, "a has no value at 5");
        assert_eq!(m.columns[1].at[1].map(|c| c.0), Some(2.0));
        assert_eq!(m.station_labels.all(&format_value), ["0", "5", "10"]);
        assert_eq!(m.x_labels.first().map(|l| l.center), Some(0.0));
    }

    #[test]
    fn many_categories_label_every_few() {
        let style = ChartStyle::light();
        let data = [series("a", (0..100).map(f64::from))];
        let m = model(&spec(ChartKind::Bar, &data, &[], false, &style));
        assert_eq!(m.x_labels.len(), 12, "every 9th of 100");
        assert_eq!(m.y_labels.first().map(String::as_str), Some("0"));
    }

    #[test]
    fn candles_take_the_domain_from_their_lows_and_highs() {
        let style = ChartStyle::light();
        let data = [
            series_ohlc(
                "ACME",
                [
                    Candle::new(10.0, 14.0, 9.0, 12.0),
                    Candle::new(12.0, 13.0, 6.0, 7.0),
                ],
            ),
            series("Mean", [11.0, 10.0]),
        ];
        let m = model(&spec(ChartKind::Candlestick, &data, &[], false, &style));
        assert!(m.categorical, "candles stand in bands");
        assert_eq!((m.y.lo, m.y.hi), (6.0, 14.0));
        assert_eq!(m.extents, [(9.0, 14.0), (6.0, 13.0)]);
        let PlotLayer::Candles {
            candles,
            slot,
            shape,
            ..
        } = &m.plot.layers[0]
        else {
            panic!("{:?}", m.plot.layers[0])
        };
        assert_eq!((*slot, *shape), (0.5, CandleShape::Body));
        assert_eq!(candles[1].x, 0.75);
        assert_eq!((candles[1].low, candles[1].high), (0.0, m.y.unit(13.0)));
        assert!(
            matches!(m.plot.layers[1], PlotLayer::Line { .. }),
            "a series of values over candles is a line"
        );
        assert_eq!(
            m.columns[0].at[1].map(|c| c.0),
            Some(7.0),
            "the close is read"
        );
        let m = model(&spec(ChartKind::Ohlc, &data, &[], false, &style));
        assert!(matches!(
            m.plot.layers[0],
            PlotLayer::Candles {
                shape: CandleShape::Ticks,
                ..
            }
        ));
    }

    #[test]
    fn bubbles_scale_their_area_by_size() {
        let style = ChartStyle::light();
        let data = [series_sized(
            "Cities",
            [(1.0, 1.0, 10.0), (2.0, 3.0, 40.0), (3.0, 2.0, 25.0)],
        )];
        let m = model(&spec(ChartKind::Bubble, &data, &[], false, &style));
        let dots = &m.scatter[0].1;
        assert_eq!(dots[0].radius, style.bubble_min);
        assert_eq!(dots[1].radius, style.bubble_max);
        let (r0, r1) = (style.bubble_min, style.bubble_max);
        let mid = ((r0 * r0 + r1 * r1) / 2.0).sqrt();
        assert!(
            (dots[2].radius - mid).abs() < 1e-4,
            "half the size, half the area between"
        );
        let PlotLayer::Bubbles { bubbles, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        assert_eq!(bubbles[0].radius, r1, "the largest drawn first");
        assert!(m.extents.is_empty());
    }

    #[test]
    fn a_trend_is_the_line_of_least_squares() {
        assert_eq!(
            least_squares([(0.0, 1.0), (1.0, 3.0), (2.0, 5.0)].into_iter()),
            Some((2.0, 1.0))
        );
        assert_eq!(least_squares([(1.0, 1.0), (1.0, 2.0)].into_iter()), None);
        let big = [(1e9, 2.0), (1e9 + 1.0, 3.0), (1e9 + 2.0, 4.0)];
        let (slope, intercept) = least_squares(big.into_iter()).unwrap();
        assert!((slope - 1.0).abs() < 1e-9 && (intercept + slope * 1e9 - 2.0).abs() < 1e-6);

        let style = ChartStyle::light();
        let data = [series("a", [1.0, 2.0, 2.0, 5.0])];
        let mut s = spec(ChartKind::Line, &data, &[], false, &style);
        s.trend = true;
        let m = model(&s);
        assert_eq!(m.trends.len(), 1);
        assert!((m.trends[0].slope - 1.2).abs() < 1e-9);
        let Some(PlotLayer::Segment { from, to, dash, .. }) = m.plot.layers.last() else {
            panic!("a trend segment")
        };
        assert!(dash.is_some());
        assert_eq!(
            (from.x, to.x),
            (0.0, 1.0),
            "from the first place to the last"
        );
        assert!((from.y - m.y.unit(0.7)).abs() < 1e-6 && (to.y - m.y.unit(4.3)).abs() < 1e-6);
    }

    #[test]
    fn a_pie_cuts_its_whole_and_closes_where_it_began() {
        let style = ChartStyle::light();
        let data = parts([("a", 1.0), ("b", 2.0), ("c", -5.0), ("d", 1.0)]);
        let m = model(&spec(ChartKind::Pie, &data, &[], false, &style));
        assert_eq!(m.total, 4.0, "a part under nothing counts as nothing");
        let ends: Vec<(f32, f32)> = m.parts.iter().map(|p| (p.start, p.end)).collect();
        assert_eq!(ends, [(0.0, 0.25), (0.25, 0.75), (0.75, 0.75), (0.75, 1.0)]);
        assert_eq!(m.parts[1].share, 0.5);
        let m = model(&spec(
            ChartKind::Donut,
            &data,
            &[false, true],
            false,
            &style,
        ));
        assert_eq!(m.total, 2.0, "a hidden part leaves the whole");
        assert_eq!(m.parts[0].inner, style.hole);
        assert_eq!(m.station_labels.all(&format_value), ["a", "c", "d"]);
        let PlotLayer::Wedges { wedges, pull, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        assert_eq!((wedges.len(), *pull), (3, style.pull));
    }

    #[test]
    fn radial_bars_share_a_turn_and_a_funnel_is_measured_against_its_widest() {
        let style = ChartStyle::light();
        let data = parts([("a", 50.0), ("b", 100.0), ("c", 150.0)]);
        let m = model(&spec(ChartKind::RadialBar, &data, &[], false, &style));
        let shares: Vec<f64> = m.parts.iter().map(|p| p.share).collect();
        assert_eq!(shares, [1.0 / 3.0, 2.0 / 3.0, 1.0]);
        assert!(m.parts[0].outer == 1.0 && m.parts[1].outer < m.parts[0].inner);
        assert_eq!(m.parts[1].shape, 3, "after its own track");
        let mut s = spec(ChartKind::RadialBar, &data, &[], false, &style);
        s.y_range = Some((0.0, 300.0));
        let m = model(&s);
        assert_eq!(m.parts[2].share, 0.5, "a range sets a full turn");

        let data = parts([("Visits", 1000.0), ("Carts", 400.0), ("Orders", 100.0)]);
        let m = model(&spec(ChartKind::Funnel, &data, &[], false, &style));
        let PlotLayer::Funnel { bands, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        let widths: Vec<(f32, f32)> = bands.iter().map(|b| (b.top, b.bottom)).collect();
        assert_eq!(widths, [(1.0, 0.4), (0.4, 0.1), (0.1, 0.1)]);
        assert_eq!(m.parts[2].share, 0.1, "a tenth of the first stage");
    }

    #[test]
    fn a_radar_rounds_its_rim_and_reads_each_spoke() {
        let style = ChartStyle::light();
        let axes = ["Speed", "Power", "Range"].map(String::from);
        let data = [
            series("a", [4.0, 3.0, 5.0]),
            series("b", [2.0, f64::NAN, 1.0]),
        ];
        let mut s = spec(ChartKind::Radar, &data, &[], false, &style);
        s.categories = Some(&axes);
        let m = model(&s);
        assert_eq!(m.y.hi, 5.0);
        assert_eq!(m.station_labels.all(&format_value), axes);
        let PlotLayer::Web { spokes, rings, .. } = &m.plot.layers[0] else {
            unreachable!()
        };
        assert_eq!((*spokes, *rings), (3, 5));
        let PlotLayer::Radar { values, .. } = &m.plot.layers[2] else {
            unreachable!()
        };
        assert_eq!(&values[..], [0.4, 0.0, 0.2], "a gap sits at the middle");
        assert_eq!(m.columns[1].at[1], None, "and is read as none");
    }

    #[test]
    fn a_view_fits_y_to_what_it_shows_and_guides_its_extremes() {
        let style = ChartStyle::light();
        let data = [series("a", [1.0, 2.0, 50.0, 60.0])];
        let quarters = ["Q1", "Q2", "Q3", "Q4"].map(String::from);
        let mut s = spec(ChartKind::Line, &data, &[], false, &style);
        s.categories = Some(&quarters);
        let m = model(&s);
        let whole = frame(&m, &window(&style, 0.0, 1.0, false));
        assert_eq!(whole.view, PlotView::FULL);
        assert_eq!(whole.y_labels, m.y_labels);
        assert_eq!(whole.x_labels, m.x_labels);
        // The first two bands: 1 to 2.
        let part = frame(&m, &window(&style, 0.0, 0.5, true));
        assert_eq!((part.view.x0, part.view.x1), (0.0, 0.5));
        assert!(part.view.y1 < 0.1, "y fits 1 to 2: {:?}", part.view);
        assert_eq!(part.y_labels.first().map(String::as_str), Some("1.0"));
        assert_eq!(part.y_labels.last().map(String::as_str), Some("2.0"));
        assert_eq!(part.grid.rows.len(), part.y_labels.len());
        let texts: Vec<&str> = part.x_labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["Q1", "Q2"]);
        assert_eq!(
            part.x_labels[0].center, 0.25,
            "the first band's middle, in view"
        );
        let g: Vec<(f64, bool)> = part.guides.iter().map(|g| (g.value, g.high)).collect();
        assert_eq!(g, [(2.0, true), (1.0, false)]);
        assert_eq!(part.guides[0].y, m.y.unit(2.0));

        // Numbers along x take round ticks within the view.
        let data = [series_xy(
            "a",
            (0..=100).map(|i| (f64::from(i), f64::from(i % 10))),
        )];
        let m = model(&spec(ChartKind::Line, &data, &[], false, &style));
        let part = frame(&m, &window(&style, 0.2, 0.4, false));
        let texts: Vec<&str> = part.x_labels.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["20", "25", "30", "35", "40"]);
        assert_eq!(part.x_labels[0].center, 0.0);
        assert!((part.x_labels[4].center - 1.0).abs() < 1e-5);
    }
}
