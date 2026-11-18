//! Charts driven through the facade: the axes line up with the plot's
//! ticks, the pointer and the keyboard move a readout every series is read
//! in, a legend entry hides its series and the axis takes the rest's
//! range, bars mark their band and a scatter its nearest dot, new data
//! through the handle redraws the plot, candles read their open, high, low
//! and close, a zoomable chart zooms and pans by wheel, pinch, drag and
//! keys held to its data, and the round charts, the funnel, the radar and
//! the bubbles read the part, the spoke or the bubble the pointer or the
//! keyboard is on.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use viso::__test_support::{DrivenApp, drive_scripted};
use viso::platform::{
    KeyCode as Key, Modifiers as RawModifiers, PointerButtons as RawButtons,
    PointerPhase as RawPhase, RawEvent, RawKey, RawPointer, RawScroll, ScrollPhase, WindowId,
};
use viso::prelude::*;
use viso::ui::{
    Axis, CandleShape, Component, EventCx, FlexStyle, Inset, NodeId, NodeStore, PlotLayer, Role,
    Sizing,
};
use viso_charts::{
    Candle, ChartHandle, ChartKind, bar_chart, bubble_chart, candlestick_chart, donut_chart,
    funnel_chart, line_chart, ohlc_chart, parts, pie_chart, radar_chart, radial_bar_chart,
    scatter_chart, series, series_ohlc, series_sized, series_xy, sparkline,
};

const STEP: Duration = Duration::from_millis(16);
const WIN: WindowId = WindowId(1);

thread_local! {
    static KIND: Cell<ChartKind> = const { Cell::new(ChartKind::Line) };
    static HEARD: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SLOT: Cell<Option<ChartHandle>> = const { Cell::new(None) };
    static SWAP: Cell<bool> = const { Cell::new(false) };
    static TREND: Cell<bool> = const { Cell::new(false) };
}

/// A hundred candles, rising on even days and falling on odd ones, a day
/// apart and a point higher each day.
fn candles() -> Vec<Candle> {
    (0..100)
        .map(|i| {
            let open = 100.0 + f64::from(i);
            let close = if i % 2 == 0 { open + 2.0 } else { open - 1.0 };
            Candle::new(open, open.max(close) + 1.0, open.min(close) - 1.0, close)
        })
        .collect()
}

fn spend() -> Vec<viso_charts::Series> {
    parts([("Rent", 420.0), ("Food", 180.0), ("Fun", 120.0)])
}

fn heard() -> Vec<String> {
    HEARD.with(|h| std::mem::take(&mut *h.borrow_mut()))
}

/// A chart 600 by 300 at (20, 20), and a sparkline under it.
struct ChartApp;

impl Application for ChartApp {
    fn new(cx: &mut AppCx) -> Self {
        cx.load_font(
            &include_bytes!("../../../crates/text/tests/fixtures/DejaVuSans-subset.ttf")[..],
        );
        ChartApp
    }

    fn window_config(&self) -> viso::ui::WindowConfig {
        viso::ui::WindowConfig {
            caption: false,
            ..Default::default()
        }
    }

    fn build(&mut self, cx: &mut BuildCx<'_>) {
        let chart: ChartHandle = cx.handle();
        SLOT.with(|s| s.set(Some(chart)));
        cx.flex(
            FlexStyle {
                size: Sizing::fill(),
                axis: Axis::Column,
                padding: Inset {
                    left: 20.0,
                    top: 20.0,
                    ..Inset::default()
                },
                gap: 20.0,
                ..FlexStyle::default()
            },
            |cx| {
                let size = Sizing::fixed(600.0, 300.0);
                let pick = move |ev: &mut EventCx<'_>, at: viso_charts::ChartPoint| {
                    HEARD.with(|h| h.borrow_mut().push(format!("{:?} {}", at.series, at.index)));
                    // Selecting gives the chart new data.
                    if SWAP.with(Cell::get) {
                        chart.set_series(ev, vec![series("Only", [100.0, 300.0, 200.0, 400.0])]);
                    }
                };
                match KIND.with(Cell::get) {
                    ChartKind::Line | ChartKind::Area => {
                        let c = line_chart(
                            "Revenue",
                            vec![
                                series("2025", [12.0, 15.0, 14.0, 19.0]),
                                series("2026", [14.0, 18.0, 21.0, 24.0]),
                            ],
                        )
                        .categories(["Q1", "Q2", "Q3", "Q4"])
                        .size(size)
                        .on_select(pick)
                        .handle(chart);
                        if TREND.with(Cell::get) { c.trend() } else { c }.build(cx)
                    }
                    ChartKind::Bar => bar_chart(
                        "Signups",
                        vec![
                            series("Web", [3.0, 5.0, 2.0]),
                            series("App", [2.0, 4.0, 6.0]),
                        ],
                    )
                    .categories(["May", "June", "July"])
                    .size(size)
                    .on_select(pick)
                    .build(cx),
                    ChartKind::Candlestick => {
                        candlestick_chart("ACME", vec![series_ohlc("ACME", candles())])
                            .size(size)
                            .zoomable()
                            .guides()
                            .on_select(pick)
                            .handle(chart)
                            .build(cx)
                    }
                    ChartKind::Ohlc => ohlc_chart(
                        "ACME",
                        vec![series_ohlc("ACME", candles().into_iter().take(4))],
                    )
                    .categories(["Mon", "Tue", "Wed", "Thu"])
                    .size(size)
                    .handle(chart)
                    .build(cx),
                    ChartKind::Bubble => bubble_chart(
                        "Cities",
                        vec![series_sized(
                            "Cities",
                            [(1.0, 1.0, 10.0), (5.0, 5.0, 40.0), (9.0, 2.0, 25.0)],
                        )],
                    )
                    .size(size)
                    .on_select(pick)
                    .build(cx),
                    ChartKind::Pie => pie_chart("Spend", spend())
                        .size(size)
                        .on_select(pick)
                        .handle(chart)
                        .build(cx),
                    ChartKind::Donut => donut_chart("Spend", spend())
                        .size(size)
                        .on_select(pick)
                        .handle(chart)
                        .build(cx),
                    ChartKind::RadialBar => radial_bar_chart("Spend", spend())
                        .size(size)
                        .on_select(pick)
                        .build(cx),
                    ChartKind::Funnel => funnel_chart(
                        "Checkout",
                        parts([("Visits", 1000.0), ("Carts", 400.0), ("Orders", 100.0)]),
                    )
                    .size(size)
                    .on_select(pick)
                    .build(cx),
                    ChartKind::Radar => radar_chart(
                        "Cars",
                        vec![
                            series("A", [4.0, 3.0, 5.0, 2.0]),
                            series("B", [2.0, 4.0, 1.0, 3.0]),
                        ],
                    )
                    .categories(["Speed", "Power", "Range", "Cost"])
                    .size(size)
                    .on_select(pick)
                    .build(cx),
                    ChartKind::Scatter => scatter_chart(
                        "Heights",
                        vec![series_xy("Sample", [(1.0, 1.0), (5.0, 5.0), (9.0, 2.0)])],
                    )
                    .size(size)
                    .on_select(pick)
                    .build(cx),
                };
                sparkline("Latency", [41.0, 38.0, 44.0, 52.0, 47.0]).build(cx);
            },
        );
    }
}

fn redraw() -> RawEvent {
    RawEvent::RedrawRequested { window: WIN }
}

fn mouse(x: f32, y: f32, buttons: RawButtons, phase: RawPhase) -> RawEvent {
    RawEvent::Pointer(RawPointer::mouse(
        WIN,
        f64::from(x),
        f64::from(y),
        buttons,
        RawModifiers::default(),
        phase,
    ))
}

fn hover(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at.0, at.1, RawButtons::NONE, RawPhase::Moved),
        redraw(),
        redraw(),
    ]
}

fn click(at: (f32, f32)) -> Vec<RawEvent> {
    vec![
        mouse(at.0, at.1, RawButtons::NONE, RawPhase::Moved),
        mouse(at.0, at.1, RawButtons::PRIMARY, RawPhase::Down),
        mouse(at.0, at.1, RawButtons::NONE, RawPhase::Up),
        redraw(),
        redraw(),
    ]
}

fn key(code: Key) -> Vec<RawEvent> {
    let raw = |pressed| {
        RawEvent::Key(RawKey {
            window: WIN,
            code,
            logical: code.us_char(),
            pressed,
            repeat: false,
            modifiers: RawModifiers::default(),
        })
    };
    vec![raw(true), raw(false), redraw(), redraw()]
}

fn run(kind: ChartKind, steps: &[Vec<RawEvent>]) -> DrivenApp<ChartApp> {
    KIND.with(|k| k.set(kind));
    heard();
    let mut script = vec![redraw(), redraw()];
    for step in steps {
        script.extend(step.iter().cloned());
    }
    script.push(redraw());
    drive_scripted::<ChartApp>(script, STEP)
}

fn find(store: &NodeStore, root: NodeId, keep: &dyn Fn(NodeId) -> bool) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if keep(id) {
            out.push(id);
        }
        let kids: Vec<NodeId> = store.arena().children(id).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

fn role(store: &NodeStore, id: NodeId) -> Option<Role> {
    store.semantics(id).map(|s| s.role)
}

fn with_role(app: &DrivenApp<ChartApp>, r: Role) -> Vec<NodeId> {
    let store = app.store();
    find(store, app.root().unwrap(), &|id| role(store, id) == Some(r))
}

/// The chart's plot: the first plot node.
fn plot(app: &DrivenApp<ChartApp>) -> NodeId {
    let store = app.store();
    find(store, app.root().unwrap(), &|id| store.plot(id).is_some())[0]
}

fn readout(app: &DrivenApp<ChartApp>) -> Option<String> {
    let tip = with_role(app, Role::Status)[0];
    let store = app.store();
    (!store.hidden(tip)).then(|| store.semantics(tip).unwrap().label.clone().unwrap())
}

/// Where fraction `(ux, uy)` of the plot is on screen.
fn on_plot(app: &DrivenApp<ChartApp>, ux: f32, uy: f32) -> (f32, f32) {
    let r = app.store().world(plot(app));
    (r.x + ux * r.w, r.y + (1.0 - uy) * r.h)
}

fn label_text(store: &NodeStore, id: NodeId) -> String {
    store
        .semantics(id)
        .and_then(|s| s.label.clone())
        .unwrap_or_default()
}

#[test]
fn the_axes_line_up_with_the_plots_ticks() {
    let app = run(ChartKind::Line, &[]);
    let store = app.store();
    let p = store.world(plot(&app));
    assert!(p.w > 500.0 && p.h > 200.0, "the plot takes the room: {p:?}");
    let grid = store.plot(plot(&app)).unwrap().grid.clone();
    // 12 to 24: ticks 12, 14, … 24.
    let labels: Vec<NodeId> = with_role(&app, Role::Label)
        .into_iter()
        .filter(|&id| {
            let r = store.world(id);
            r.x + r.w <= p.x + 0.5 && r.y >= p.y - 20.0
        })
        .collect();
    assert_eq!(labels.len(), grid.rows.len());
    let texts: Vec<String> = labels.iter().map(|&id| label_text(store, id)).collect();
    assert_eq!(texts, ["24", "22", "20", "18", "16", "14", "12"]);
    for (&id, &row) in labels.iter().zip(grid.rows.iter().rev()) {
        let r = store.world(id);
        let tick = p.y + (1.0 - row) * p.h;
        assert!((r.y + r.h / 2.0 - tick).abs() < 1.0, "label on its tick");
    }
    // The categories sit under the bands' middles.
    let q2 = with_role(&app, Role::Label)
        .into_iter()
        .find(|&id| label_text(store, id) == "Q2")
        .unwrap();
    let r = store.world(q2);
    assert!((r.x + r.w / 2.0 - (p.x + 0.375 * p.w)).abs() < 1.0);
    assert!(r.y >= p.y + p.h);
    // The legend: one check box per series.
    let legend = with_role(&app, Role::CheckBox);
    assert_eq!(legend.len(), 2);
    let sparkline = with_role(&app, Role::Image)[0];
    assert_eq!(label_text(store, sparkline), "Latency: 41 → 47 (38 – 52)");
}

#[test]
fn the_pointer_reads_every_series_at_the_nearest_place() {
    let app = run(ChartKind::Line, &[]);
    let at = on_plot(&app, 0.4, 0.5);
    let app = run(ChartKind::Line, &[hover(at)]);
    assert_eq!(readout(&app).as_deref(), Some("Q2: 2025 15, 2026 18"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.line, Some(0.375), "the crosshair on Q2");
    assert_eq!(mark.dots.len(), 2);
    let away = (at.0, 600.0);
    let app = run(ChartKind::Line, &[hover(at), hover(away)]);
    assert_eq!(readout(&app), None, "leaving hides it");
    assert!(app.store().plot(plot(&app)).unwrap().mark.is_none());
    run(ChartKind::Line, &[click(at)]);
    assert_eq!(heard(), ["None 1"]);
}

#[test]
fn the_keyboard_moves_the_readout() {
    let tab = key(Key::Tab);
    let app = run(
        ChartKind::Line,
        &[tab.clone(), key(Key::Right), key(Key::Right)],
    );
    assert_eq!(readout(&app).as_deref(), Some("Q2: 2025 15, 2026 18"));
    let app = run(ChartKind::Line, &[tab.clone(), key(Key::End)]);
    assert_eq!(readout(&app).as_deref(), Some("Q4: 2025 19, 2026 24"));
    let app = run(
        ChartKind::Line,
        &[tab.clone(), key(Key::Home), key(Key::Escape)],
    );
    assert_eq!(readout(&app), None);
    run(ChartKind::Line, &[tab, key(Key::Left), key(Key::Enter)]);
    assert_eq!(heard(), ["None 3"], "Left from nothing starts at the end");
}

#[test]
fn a_legend_entry_hides_its_series_and_the_axis_takes_the_rest() {
    let app = run(ChartKind::Line, &[]);
    let entry = app.store().world(with_role(&app, Role::CheckBox)[1]);
    let press = click((entry.x + entry.w / 2.0, entry.y + entry.h / 2.0));
    let app = run(ChartKind::Line, std::slice::from_ref(&press));
    let store = app.store();
    let shown = store.plot(plot(&app)).unwrap();
    assert_eq!(shown.layers.len(), 1, "2026 is hidden");
    let entry = with_role(&app, Role::CheckBox)[1];
    assert_eq!(
        store.semantic_state(entry).and_then(|s| s.checked),
        Some(false)
    );
    assert_eq!(store.opacity(entry), 0.4);
    // 12 to 19 now: ticks 12, 13, … 19.
    assert_eq!(shown.grid.rows.len(), 8, "{:?}", shown.grid.rows);
    let app = run(ChartKind::Line, &[press.clone(), press]);
    assert_eq!(app.store().plot(plot(&app)).unwrap().layers.len(), 2);
}

#[test]
fn bars_mark_their_band_and_a_scatter_its_nearest_dot() {
    let app = run(ChartKind::Bar, &[]);
    let PlotLayer::Bars { bars, .. } = &app.store().plot(plot(&app)).unwrap().layers[0] else {
        panic!("bars")
    };
    assert_eq!(bars.len(), 6);
    let at = on_plot(&app, 0.5, 0.2);
    let app = run(ChartKind::Bar, &[hover(at)]);
    assert_eq!(readout(&app).as_deref(), Some("June: Web 5, App 4"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    let band = mark.band.unwrap();
    assert!((band.0 - 1.0 / 3.0).abs() < 1e-6 && (band.1 - 2.0 / 3.0).abs() < 1e-6);
    assert!(mark.dots.is_empty() && mark.line.is_none());

    let app = run(ChartKind::Scatter, &[]);
    let model = app.store().plot(plot(&app)).unwrap().clone();
    let PlotLayer::Dots { points, .. } = &model.layers[0] else {
        panic!("dots")
    };
    let middle = points[1];
    let near = on_plot(&app, middle.x + 0.01, middle.y + 0.02);
    let app = run(ChartKind::Scatter, &[hover(near)]);
    assert_eq!(readout(&app).as_deref(), Some("Sample: 5, 5"));
    let far = on_plot(&app, middle.x + 0.2, middle.y - 0.3);
    let app = run(ChartKind::Scatter, &[hover(near), hover(far)]);
    assert_eq!(readout(&app), None, "no dot within reach");
    run(ChartKind::Scatter, &[click(near)]);
    assert_eq!(heard(), ["Some(0) 1"]);
}

#[test]
fn new_data_through_the_handle_redraws_the_plot() {
    let app = run(ChartKind::Line, &[]);
    let at = on_plot(&app, 0.1, 0.5);
    SWAP.with(|s| s.set(true));
    let app = run(ChartKind::Line, &[click(at)]);
    SWAP.with(|s| s.set(false));
    let store = app.store();
    let shown = store.plot(plot(&app)).unwrap();
    assert_eq!(shown.layers.len(), 1);
    assert_eq!(readout(&app), None, "the readout leaves with the old data");
    let texts: Vec<String> = with_role(&app, Role::Label)
        .into_iter()
        .map(|id| label_text(store, id))
        .collect();
    assert!(
        texts.iter().any(|t| t == "400"),
        "the axis takes the new range: {texts:?}"
    );
    assert_eq!(
        with_role(&app, Role::CheckBox).len(),
        1,
        "the legend names the new series"
    );
    let chart = SLOT.with(Cell::get).unwrap();
    assert_eq!(chart.hovered(app.states()), None);
}

fn wheel(at: (f32, f32), dy: f32, control: bool) -> Vec<RawEvent> {
    vec![
        mouse(at.0, at.1, RawButtons::NONE, RawPhase::Moved),
        RawEvent::Scroll(RawScroll {
            window: WIN,
            x: f64::from(at.0),
            y: f64::from(at.1),
            delta_x: 0.0,
            delta_y: f64::from(dy),
            modifiers: RawModifiers {
                control,
                ..RawModifiers::default()
            },
            phase: ScrollPhase::None,
        }),
        redraw(),
        redraw(),
    ]
}

fn drag(from: (f32, f32), to: (f32, f32)) -> Vec<RawEvent> {
    let mut out = vec![
        mouse(from.0, from.1, RawButtons::NONE, RawPhase::Moved),
        mouse(from.0, from.1, RawButtons::PRIMARY, RawPhase::Down),
    ];
    for k in 1..=6 {
        let t = k as f32 / 6.0;
        let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
        out.push(mouse(x, y, RawButtons::PRIMARY, RawPhase::Moved));
        out.push(redraw());
    }
    out.push(mouse(to.0, to.1, RawButtons::NONE, RawPhase::Up));
    out.extend([redraw(), redraw()]);
    out
}

/// The part of the data the chart shows.
fn view_of(app: &DrivenApp<ChartApp>) -> (f32, f32) {
    SLOT.with(Cell::get).unwrap().view(app.states())
}

fn texts(app: &DrivenApp<ChartApp>) -> Vec<String> {
    let store = app.store();
    with_role(app, Role::Label)
        .into_iter()
        .map(|id| label_text(store, id))
        .collect()
}

/// The chart's own node: the group named `name`.
fn summary(app: &DrivenApp<ChartApp>, name: &str) -> Option<String> {
    let store = app.store();
    with_role(app, Role::Group)
        .into_iter()
        .find(|&id| store.semantics(id).and_then(|s| s.label.as_deref()) == Some(name))
        .and_then(|id| store.semantics(id).and_then(|s| s.value.clone()))
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn candles_read_their_open_high_low_and_close_and_guide_their_extremes() {
    let app = run(ChartKind::Candlestick, &[]);
    let shown = app.store().plot(plot(&app)).unwrap().clone();
    let PlotLayer::Candles { candles, shape, .. } = &shown.layers[0] else {
        panic!("candles")
    };
    assert_eq!((candles.len(), *shape), (100, CandleShape::Body));
    assert_eq!(shown.guides.len(), 2, "the highest and the lowest");
    let t = texts(&app);
    assert!(
        t.iter().any(|t| t == "201") && t.iter().any(|t| t == "99"),
        "{t:?}"
    );
    let at = on_plot(&app, 1.5 / 100.0, 0.5);
    let app = run(ChartKind::Candlestick, &[hover(at)]);
    assert_eq!(
        readout(&app).as_deref(),
        Some("1: ACME open 101, high 102, low 99, close 100")
    );
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.band, Some((0.01, 0.02)));

    let app = run(ChartKind::Ohlc, &[]);
    let PlotLayer::Candles { shape, .. } = &app.store().plot(plot(&app)).unwrap().layers[0] else {
        panic!("candles")
    };
    assert_eq!(*shape, CandleShape::Ticks);
    let app = run(ChartKind::Ohlc, &[key(Key::Tab), key(Key::End)]);
    assert_eq!(
        readout(&app).as_deref(),
        Some("Thu: ACME open 103, high 104, low 101, close 102")
    );
}

#[test]
fn a_zoomable_chart_zooms_and_pans_held_to_its_data() {
    let app = run(ChartKind::Candlestick, &[]);
    let mid = on_plot(&app, 0.5, 0.5);
    let plot_w = app.store().world(plot(&app)).w;
    // A wheel turned up a notch zooms in about the pointer.
    let zoom = wheel(mid, -240.0, false);
    let app = run(ChartKind::Candlestick, std::slice::from_ref(&zoom));
    let (x0, x1) = view_of(&app);
    assert!(
        near(x1 - x0, (-1.0f32).exp()) && near((x0 + x1) / 2.0, 0.5),
        "{x0} {x1}"
    );
    let shown = app.store().plot(plot(&app)).unwrap().clone();
    assert_eq!((shown.view.x0, shown.view.x1), (x0, x1));
    assert!(
        shown.view.y0 > 0.05 && shown.view.y1 < 0.95,
        "y fits what is in view: {:?}",
        shown.view
    );
    assert!(
        !texts(&app).iter().any(|t| t == "10"),
        "the axis labels what is in view"
    );
    assert_eq!(summary(&app, "ACME").as_deref(), Some("Showing 32 to 67"));
    // A drag to the left pans on, by as far as it moved.
    let left = (mid.0 - 120.0, mid.1);
    let app = run(ChartKind::Candlestick, &[zoom.clone(), drag(mid, left)]);
    let (p0, p1) = view_of(&app);
    assert!(
        near(p0 - x0, 120.0 / plot_w * (x1 - x0)) && near(p1 - p0, x1 - x0),
        "{p0}"
    );
    // Control and the wheel pinch.
    let app = run(ChartKind::Candlestick, &[wheel(mid, -100.0, true)]);
    let (q0, q1) = view_of(&app);
    assert!(q1 - q0 < 0.9, "{q0} {q1}");
    // Turned out far, it shows everything and no more.
    let app = run(
        ChartKind::Candlestick,
        &[zoom.clone(), wheel(mid, 2400.0, false)],
    );
    assert_eq!(view_of(&app), (0.0, 1.0));
    assert_eq!(summary(&app, "ACME"), None);

    // The keys: plus zooms about the readout, Page Down pans, End carries
    // the view to the end, 0 shows all.
    let tab = key(Key::Tab);
    let app = run(ChartKind::Candlestick, &[tab.clone(), key(Key::Equal)]);
    let (k0, k1) = view_of(&app);
    assert!(near(k1 - k0, 1.0 / 1.5), "{k0} {k1}");
    let app = run(
        ChartKind::Candlestick,
        &[
            tab.clone(),
            key(Key::Equal),
            key(Key::Equal),
            key(Key::Home),
            key(Key::PageDown),
        ],
    );
    let (h0, h1) = view_of(&app);
    assert!(near(h0, 0.8 * (h1 - h0)), "{h0} {h1}");
    let app = run(
        ChartKind::Candlestick,
        &[tab.clone(), key(Key::Equal), key(Key::Equal), key(Key::End)],
    );
    assert_eq!(view_of(&app).1, 1.0, "the view follows the readout");
    assert_eq!(readout(&app).as_deref().map(|r| &r[..3]), Some("99:"));
    let app = run(
        ChartKind::Candlestick,
        &[
            tab,
            key(Key::Equal),
            key(Key::Minus),
            key(Key::Equal),
            key(Key::Digit0),
        ],
    );
    assert_eq!(view_of(&app), (0.0, 1.0));
}

#[test]
fn a_pie_reads_the_wedge_under_the_pointer_and_the_keys_walk_its_parts() {
    let app = run(ChartKind::Pie, &[]);
    let r = app.store().world(plot(&app));
    assert!(near(r.w, r.h), "a round chart is square: {r:?}");
    assert!(
        texts(&app).iter().any(|t| t == "58%"),
        "a wedge wide enough shows its share"
    );
    let rent = on_plot(&app, 0.75, 0.5);
    let app = run(ChartKind::Pie, &[hover(rent)]);
    assert_eq!(readout(&app).as_deref(), Some("Rent: 420, 58%"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.part, Some(0));
    let fun = {
        let a = 0.9 * std::f32::consts::TAU;
        on_plot(&app, 0.5 + 0.3 * a.sin(), 0.5 + 0.3 * a.cos())
    };
    let app = run(ChartKind::Pie, &[hover(fun)]);
    assert_eq!(readout(&app).as_deref(), Some("Fun: 120, 17%"));
    run(ChartKind::Pie, &[click(fun)]);
    assert_eq!(heard(), ["Some(2) 0"]);
    let tab = key(Key::Tab);
    let app = run(
        ChartKind::Pie,
        &[tab.clone(), key(Key::Right), key(Key::Right)],
    );
    assert_eq!(readout(&app).as_deref(), Some("Food: 180, 25%"));
    assert_eq!(summary(&app, "Spend").as_deref(), Some("Total 720"));
    // Hiding a part leaves the whole.
    let entry = app.store().world(with_role(&app, Role::CheckBox)[0]);
    let press = click((entry.x + entry.w / 2.0, entry.y + entry.h / 2.0));
    let app = run(ChartKind::Pie, &[press, tab, key(Key::Right)]);
    assert_eq!(readout(&app).as_deref(), Some("Food: 180, 60%"));
}

#[test]
fn a_donut_reads_its_total_in_the_middle_or_the_part_it_is_on() {
    let app = run(ChartKind::Donut, &[]);
    let t = texts(&app);
    assert!(
        t.iter().any(|t| t == "720") && t.iter().any(|t| t == "Total"),
        "{t:?}"
    );
    let food = {
        let a = 0.7 * std::f32::consts::TAU;
        on_plot(&app, 0.5 + 0.4 * a.sin(), 0.5 + 0.4 * a.cos())
    };
    let app = run(ChartKind::Donut, &[hover(food)]);
    assert_eq!(readout(&app).as_deref(), Some("Food: 180, 25%"));
    let t = texts(&app);
    assert!(
        t.iter().any(|t| t == "180") && !t.iter().any(|t| t == "Total"),
        "{t:?}"
    );
    let hole = on_plot(&app, 0.5, 0.5);
    let app = run(ChartKind::Donut, &[hover(hole)]);
    assert_eq!(readout(&app), None, "the hole reads nothing");
}

#[test]
fn radial_bars_a_funnel_and_a_radar_read_their_parts() {
    let app = run(ChartKind::RadialBar, &[]);
    assert!(
        texts(&app).iter().any(|t| t == "Food  43%"),
        "{:?}",
        texts(&app)
    );
    let rim = on_plot(&app, 0.5, 0.99);
    let app = run(ChartKind::RadialBar, &[hover(rim)]);
    assert_eq!(readout(&app).as_deref(), Some("Rent: 420, 100%"));
    let app = run(ChartKind::RadialBar, &[key(Key::Tab), key(Key::End)]);
    assert_eq!(readout(&app).as_deref(), Some("Fun: 120, 29%"));

    let app = run(ChartKind::Funnel, &[]);
    assert!(texts(&app).iter().any(|t| t == "Visits 1,000"));
    let carts = on_plot(&app, 0.5, 0.5);
    let app = run(ChartKind::Funnel, &[hover(carts)]);
    assert_eq!(readout(&app).as_deref(), Some("Carts: 400, 40%"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.part, Some(1));
    let beside = on_plot(&app, 0.02, 0.1);
    let app = run(ChartKind::Funnel, &[hover(beside)]);
    assert_eq!(readout(&app), None, "beside the narrow band");

    let app = run(ChartKind::Radar, &[]);
    let t = texts(&app);
    assert!(
        ["Speed", "Power", "Range", "Cost"]
            .iter()
            .all(|n| t.iter().any(|t| t == n))
    );
    let power = on_plot(&app, 0.8, 0.52);
    let app = run(ChartKind::Radar, &[hover(power)]);
    assert_eq!(readout(&app).as_deref(), Some("Power: A 3, B 4"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.part, Some(1));
    let app = run(ChartKind::Radar, &[key(Key::Tab), key(Key::Right)]);
    assert_eq!(readout(&app).as_deref(), Some("Speed: A 4, B 2"));
}

#[test]
fn bubbles_read_their_size_and_a_trend_is_told() {
    let app = run(ChartKind::Bubble, &[]);
    let PlotLayer::Bubbles { bubbles, .. } = &app.store().plot(plot(&app)).unwrap().layers[0]
    else {
        panic!("bubbles")
    };
    let big = bubbles[0];
    // Inside the big bubble, off its middle.
    let at = on_plot(&app, big.at.x + 0.02, big.at.y + 0.02);
    let app = run(ChartKind::Bubble, &[hover(at)]);
    assert_eq!(readout(&app).as_deref(), Some("Cities: 5, 5, size 40"));
    let mark = app.store().plot(plot(&app)).unwrap().mark.clone().unwrap();
    assert_eq!(mark.radius, big.radius);

    TREND.with(|t| t.set(true));
    let app = run(ChartKind::Line, &[]);
    TREND.with(|t| t.set(false));
    let layers = app.store().plot(plot(&app)).unwrap().layers.clone();
    let trends = layers
        .iter()
        .filter(|l| matches!(l, PlotLayer::Segment { .. }))
        .count();
    assert_eq!(trends, 2);
    assert_eq!(
        summary(&app, "Revenue").as_deref(),
        Some("2025 trend +2 per step; 2026 trend +3.3 per step")
    );
}
