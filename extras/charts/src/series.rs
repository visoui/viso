//! A chart's data: named series of values, of points, of candles or of
//! sized points.

use viso_ui::Rgba;

/// What a price opened, peaked, bottomed and closed at over one stretch of
/// time: a candle of a candlestick or an OHLC chart.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

impl Candle {
    /// A candle that opened at `open`, peaked at `high`, bottomed at `low`
    /// and closed at `close`.
    pub fn new(open: f64, high: f64, low: f64, close: f64) -> Self {
        Candle {
            open,
            high,
            low,
            close,
        }
    }

    /// Whether it closed at or over its open.
    pub fn rose(&self) -> bool {
        self.close >= self.open
    }

    /// Whether all four are numbers.
    pub(crate) fn is_finite(&self) -> bool {
        self.open.is_finite()
            && self.high.is_finite()
            && self.low.is_finite()
            && self.close.is_finite()
    }
}

/// A named run of data a chart draws. Construct one with [`series`] (values
/// at the chart's categories, or at `0, 1, 2, …`), [`series_xy`] (points),
/// [`series_ohlc`] or [`series_ohlc_xy`] (candles), [`series_sized`]
/// (bubbles), or a list of them with [`parts`] (the parts of a whole). A
/// value that is not a number leaves a gap.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub(crate) name: String,
    pub(crate) points: Vec<(f64, f64)>,
    pub(crate) color: Option<Rgba>,
    /// A candle per point, the point's value its close.
    pub(crate) candles: Option<Vec<Candle>>,
    /// A size per point, for a bubble.
    pub(crate) sizes: Option<Vec<f64>>,
}

/// A series named `name` of `values`, one per category in order.
pub fn series(name: impl Into<String>, values: impl IntoIterator<Item = f64>) -> Series {
    Series {
        name: name.into(),
        points: values
            .into_iter()
            .enumerate()
            .map(|(i, v)| (i as f64, v))
            .collect(),
        color: None,
        candles: None,
        sizes: None,
    }
}

/// A series named `name` of `(x, y)` points; a line joins them in order of
/// `x`.
pub fn series_xy(name: impl Into<String>, points: impl IntoIterator<Item = (f64, f64)>) -> Series {
    let mut points: Vec<(f64, f64)> = points.into_iter().collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    Series {
        name: name.into(),
        points,
        color: None,
        candles: None,
        sizes: None,
    }
}

/// A series named `name` of `candles`, one per category in order (or at
/// `0, 1, 2, …`).
pub fn series_ohlc(name: impl Into<String>, candles: impl IntoIterator<Item = Candle>) -> Series {
    let candles: Vec<Candle> = candles.into_iter().collect();
    Series {
        name: name.into(),
        points: candles
            .iter()
            .enumerate()
            .map(|(i, c)| (i as f64, c.close))
            .collect(),
        color: None,
        candles: Some(candles),
        sizes: None,
    }
}

/// A series named `name` of candles each at its own `x` (a time, say), in
/// order of `x`; the axis is labelled with each candle's `x`.
pub fn series_ohlc_xy(
    name: impl Into<String>,
    candles: impl IntoIterator<Item = (f64, Candle)>,
) -> Series {
    let mut candles: Vec<(f64, Candle)> = candles.into_iter().collect();
    candles.sort_by(|a, b| a.0.total_cmp(&b.0));
    Series {
        name: name.into(),
        points: candles.iter().map(|(x, c)| (*x, c.close)).collect(),
        color: None,
        candles: Some(candles.into_iter().map(|(_, c)| c).collect()),
        sizes: None,
    }
}

/// A series named `name` of `(x, y, size)` points: a bubble at each, its
/// area as its size is against the others'.
pub fn series_sized(
    name: impl Into<String>,
    points: impl IntoIterator<Item = (f64, f64, f64)>,
) -> Series {
    let mut points: Vec<(f64, f64, f64)> = points.into_iter().collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    Series {
        name: name.into(),
        points: points.iter().map(|p| (p.0, p.1)).collect(),
        color: None,
        candles: None,
        sizes: Some(points.into_iter().map(|p| p.2).collect()),
    }
}

/// The parts of a whole, each a series of one value: what a pie, a donut, a
/// radial bar or a funnel chart draws, a part to a series.
pub fn parts<S: Into<String>>(parts: impl IntoIterator<Item = (S, f64)>) -> Vec<Series> {
    parts
        .into_iter()
        .map(|(name, value)| series(name, [value]))
        .collect()
}

impl Series {
    /// Draw it in `color` in place of its slot's.
    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Its points: `(index, value)` for a series of values, `(index, close)`
    /// for one of candles.
    pub fn points(&self) -> &[(f64, f64)] {
        &self.points
    }

    /// Its candles, for a series of candles.
    pub fn candles(&self) -> Option<&[Candle]> {
        self.candles.as_deref()
    }

    /// Its points' sizes, for a series of bubbles.
    pub fn sizes(&self) -> Option<&[f64]> {
        self.sizes.as_deref()
    }

    /// Its first value that is a number: what a part of a whole is worth.
    pub(crate) fn first_value(&self) -> f64 {
        self.points
            .iter()
            .map(|p| p.1)
            .find(|v| v.is_finite())
            .unwrap_or(0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_sort_by_x_and_keep_what_rides_on_them() {
        let s = series_sized("a", [(3.0, 1.0, 30.0), (1.0, 2.0, 10.0)]);
        assert_eq!(s.points(), [(1.0, 2.0), (3.0, 1.0)]);
        assert_eq!(s.sizes(), Some(&[10.0, 30.0][..]));
        let c = series_ohlc_xy(
            "b",
            [
                (9.0, Candle::new(1.0, 2.0, 0.5, 1.5)),
                (4.0, Candle::new(3.0, 4.0, 2.0, 2.5)),
            ],
        );
        assert_eq!(
            c.points(),
            [(4.0, 2.5), (9.0, 1.5)],
            "a candle's value is its close"
        );
        assert!(!c.candles().unwrap()[0].rose() && c.candles().unwrap()[1].rose());
        let p = parts([("Rent", 420.0), ("Food", f64::NAN)]);
        assert_eq!(p[0].first_value(), 420.0);
        assert_eq!(
            p[1].first_value(),
            0.0,
            "a part that is not a number is worth nothing"
        );
    }
}
