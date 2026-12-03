# viso-charts

Charts for Viso apps: line, area, bar, scatter, candlestick, OHLC and bubble
charts of named series against axes; pie, donut, radial bar and funnel charts
of the parts of a whole; radar charts; and sparklines. It is an optional extra
for [Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate. Each chart is a builder that
builds into a `BuildCx` and hands back a `ChartHandle`.

```rust
use viso_charts::{Candle, bar_chart, candlestick_chart, donut_chart, line_chart, parts, series, series_ohlc, sparkline};

line_chart(
    "Revenue",
    vec![series("2025", [12.0, 15.0, 14.0, 19.0]), series("2026", [14.0, 18.0, 21.0, 24.0])],
)
.categories(["Q1", "Q2", "Q3", "Q4"])
.smooth()
.build(cx);
bar_chart("Signups", vec![series("Web", [3.0, 5.0]), series("App", [2.0, 4.0])])
    .categories(["May", "June"])
    .stacked()
    .build(cx);
candlestick_chart(
    "ACME",
    vec![series_ohlc("ACME", [Candle::new(10.0, 12.0, 9.0, 11.5), Candle::new(11.5, 13.0, 11.0, 12.0)])],
)
.zoomable()
.guides()
.build(cx);
donut_chart("Spend", parts([("Rent", 420.0), ("Food", 180.0)])).build(cx);
sparkline("Latency", [41.0, 38.0, 44.0, 52.0, 47.0]).build(cx);
```

A chart's plot is one node. Its series are worked out once into fractions of
the plot, and the plot maps them into whatever box layout gives it, so a
resize repaints without rebuilding anything. A long line draws only as many
points as its box has pixel columns to show, and candles too dense to tell
apart merge.

- Series: `series` for values at categories, `series_xy` for points,
  `series_ohlc` and `series_ohlc_xy` for `Candle`s, `series_sized` for
  bubbles, and `parts` for round charts and funnels.
- Options: `categories`, `stacked`, `smooth`, `y_range`, `legend`,
  `max_x_labels`, `x_format`, `y_format`, `value_format` and `style`.
- `zoomable` pans and zooms along `x`: the wheel or a pinch zooms about the
  pointer, a drag pans, and `+`, `-`, `0`, Page Up and Page Down do the same
  from the keyboard. `guides` marks the highest and lowest value in view, and
  `trend` draws a least-squares line through each series.
- Series take eight hues in a fixed order chosen to stay apart under the
  common color-vision deficiencies, in light and dark steps
  (`ChartStyle::light`, `ChartStyle::dark`). Two series or more get a legend
  whose entries hide and show their series.
- The pointer or a tap shows a readout of the place under it. The chart is
  one tab stop: Left and Right, Home and End move the readout, Enter selects
  it and Escape hides it. Assistive technology reads the readout as a polite
  live region. `on_select` gets the selected `ChartPoint`.
- `ChartHandle` gives a built chart new data (`set_series`,
  `set_categories`), moves its view (`set_view`, `view`) and reads it
  (`hovered`, `is_hidden`).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
