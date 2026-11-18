//! Charts drawn by the CPU rasterizer, matching blessed goldens: a smooth
//! line chart with its crosshair readout mark, and stacked bars; candles
//! with their guides and a trend, OHLC ticks, a pie with a wedge pulled out,
//! a donut, radial bars, a radar, a funnel and bubbles.

use viso::__test_support::golden;
use viso::gpu::{CpuRaster, GpuBackend, RawWindowHandle};
use viso::render::{Rect, Renderer};
use viso::ui::{
    BindingTable, BoxStyle, Component, Inset, NodeId, NodeStore, PlotMark, Point,
    SemanticProjector, Sizing, StateStore, TextEdits, VirtualLists, paint_tree,
};
use viso::widgets::{ViewStyle, view};
use viso_charts::{
    Candle, ChartStyle, area_chart, bar_chart, bubble_chart, candlestick_chart, donut_chart,
    funnel_chart, line_chart, ohlc_chart, parts, pie_chart, radar_chart, radial_bar_chart, series,
    series_ohlc, series_sized,
};

const GW: u32 = 480;
const GH: u32 = 560;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const TOL: u8 = 2;

fn plots(store: &NodeStore, root: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if store.plot(id).is_some() {
            out.push(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// Draw `scene` into a `w` by `h` target, its first plot marked `mark`, and
/// check it against golden `name`.
fn check(
    name: &str,
    w: u32,
    h: u32,
    scene: impl Component,
    mark: impl FnOnce(&mut NodeStore, &[NodeId]),
) {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let root = {
        let mut cx = viso::ui::BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        scene.build(&mut cx);
        cx.root().unwrap()
    };
    let found = plots(&store, root);
    mark(&mut store, &found);
    store.layout(
        root,
        Rect::new(0.0, 0.0, w as f32, h as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [w as f32, h as f32]);
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), name),
        w,
        h,
        &actual,
        TOL,
    );
}

#[test]
fn more_charts_match_golden() {
    let style = ChartStyle::light();
    let wide = Sizing::fixed(448.0, 150.0);
    let half = Sizing::fixed(216.0, 170.0);
    let row = |gap: f32| ViewStyle {
        axis: viso::ui::Axis::Row,
        gap,
        size: Sizing::fixed(448.0, 170.0),
        ..Default::default()
    };
    let spend = || parts([("Rent", 420.0), ("Food", 180.0), ("Fun", 120.0)]);
    let scene = view(ViewStyle {
        padding: Inset::all(16.0),
        gap: 16.0,
        size: Sizing::fill(),
        background: BoxStyle::solid(style.surface),
        ..Default::default()
    })
    .children(move |cx| {
        let candles: Vec<Candle> = (0..40)
            .map(|i| {
                let t = f64::from(i);
                let open = 100.0 + 8.0 * (t * 0.35).sin() + t * 0.4;
                let close = open + 3.0 * (t * 1.7).cos();
                Candle::new(open, open.max(close) + 1.5, open.min(close) - 1.5, close)
            })
            .collect();
        candlestick_chart("ACME", vec![series_ohlc("ACME", candles.clone())])
            .guides()
            .trend()
            .size(wide)
            .build(cx);
        ohlc_chart(
            "ACME",
            vec![series_ohlc("ACME", candles.into_iter().take(12))],
        )
        .size(Sizing::fixed(448.0, 110.0))
        .build(cx);
        view(row(16.0))
            .children(move |cx| {
                pie_chart("Spend", spend()).size(half).build(cx);
                donut_chart("Spend", spend()).size(half).build(cx);
            })
            .build(cx);
        view(row(16.0))
            .children(move |cx| {
                radial_bar_chart("Spend", spend()).size(half).build(cx);
                radar_chart(
                    "Cars",
                    vec![
                        series("A", [4.0, 3.0, 5.0, 2.0, 4.0]),
                        series("B", [2.0, 4.0, 1.0, 3.0, 5.0]),
                    ],
                )
                .categories(["Speed", "Power", "Range", "Cost", "Room"])
                .size(half)
                .build(cx);
            })
            .build(cx);
        view(row(16.0))
            .children(move |cx| {
                funnel_chart(
                    "Checkout",
                    parts([("Visits", 1000.0), ("Carts", 400.0), ("Orders", 100.0)]),
                )
                .size(half)
                .build(cx);
                bubble_chart(
                    "Cities",
                    vec![
                        series_sized(
                            "North",
                            [(1.0, 2.0, 10.0), (4.0, 5.0, 40.0), (8.0, 3.0, 25.0)],
                        ),
                        series_sized("South", [(2.0, 6.0, 15.0), (6.0, 1.0, 5.0)]),
                    ],
                )
                .trend()
                .size(half)
                .build(cx);
            })
            .build(cx);
    });
    // The pie's first wedge as the readout marks it: pulled out.
    check("charts_more", GW, 900, scene, |store, plots| {
        store.set_plot_mark(
            plots[2],
            Some(PlotMark {
                part: Some(0),
                ..PlotMark::default()
            }),
        );
    });
}

#[test]
fn charts_match_golden() {
    let mut gpu = CpuRaster::new();
    let surface = gpu.create_surface(RawWindowHandle::Headless, GW, GH);
    let format = gpu.surface_format(surface);
    let mut renderer = Renderer::new(&mut gpu, format);
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let style = ChartStyle::light();
    let size = Sizing::fixed(448.0, 160.0);
    let scene = view(ViewStyle {
        padding: Inset::all(16.0),
        gap: 16.0,
        size: Sizing::fill(),
        background: BoxStyle::solid(style.surface),
        ..Default::default()
    })
    .children(move |cx| {
        let quarters = ["Q1", "Q2", "Q3", "Q4", "Q5", "Q6"];
        line_chart(
            "Revenue",
            vec![
                series("2025", [12.0, 15.0, 14.0, 19.0, 17.0, 22.0]),
                series("2026", [14.0, 18.0, 21.0, 24.0, 20.0, 26.0]),
            ],
        )
        .categories(quarters)
        .smooth()
        .size(size)
        .build(cx);
        area_chart(
            "Load",
            vec![series("Load", [3.0, 6.0, 4.0, f64::NAN, 5.0, 8.0])],
        )
        .categories(quarters)
        .size(size)
        .build(cx);
        bar_chart(
            "Signups",
            vec![
                series("Web", [3.0, 5.0, 2.0]),
                series("App", [2.0, 4.0, 6.0]),
            ],
        )
        .categories(["May", "June", "July"])
        .stacked()
        .size(size)
        .build(cx);
    });
    let root = {
        let mut cx = viso::ui::BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        scene.build(&mut cx);
        cx.root().unwrap()
    };
    // The readout's mark on the line chart's Q3, as a pointer there sets it.
    let line = plots(&store, root)[0];
    let x = 2.5 / 6.0;
    let dots = vec![
        (Point::new(x, (14.0 - 12.0) / 14.0), style.palette[0]),
        (Point::new(x, (21.0 - 12.0) / 14.0), style.palette[1]),
    ];
    store.set_plot_mark(
        line,
        Some(PlotMark {
            line: Some(x),
            color: style.baseline,
            dots,
            radius: style.dot_radius,
            ring: style.surface,
            ..PlotMark::default()
        }),
    );
    store.layout(
        root,
        Rect::new(0.0, 0.0, GW as f32, GH as f32),
        &mut Vec::new(),
    );
    let mut primitives = Vec::new();
    paint_tree(&store, root, &mut primitives);
    renderer.upload(&mut gpu, &primitives);
    renderer.submit(&mut gpu, surface, CLEAR, [GW as f32, GH as f32]);
    let actual = gpu.read_pixels_bgra8(surface);
    golden::check_bgra8(
        &golden::path(env!("CARGO_MANIFEST_DIR"), "charts"),
        GW,
        GH,
        &actual,
        TOL,
    );
}
