//! The [`Chart`] component: a chart of any [`ChartKind`] with its axes (or
//! its labels about a round figure), its legend, an optional pan and zoom
//! along `x`, and a readout of what the pointer or the keyboard points at.

use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use std::rc::Rc;

use viso_ui::{
    AbsoluteInsets, AbsoluteStyle, Align, Axis, BoxStyle, BuildCx, Component, Controls, CursorIcon,
    DispatchPhase, DragPhase, EventCx, FlexStyle, FocusChange, FontWeight, Inset, Justify, Key,
    LeafStyle, Length, LiveRegion, NodeId, PinchPhase, Placement, PlotMark, PlotView,
    PointerButtons, PointerPhase, Rgba, Role, SemanticState, Semantics, Shadow, Sizing, Span,
    StateId, StateValue, StructureCx, TextAlign,
};
use viso_widgets::label;

use crate::model::{ChartKind, Framing, Model, Spec, Window, frame, model, stations_in};
use crate::scale::{format_tick, format_value};
use crate::series::Series;
use crate::style::ChartStyle;

/// How near, in points, the pointer must come to a scatter's dot to read
/// it.
const REACH: f32 = 24.0;

/// The fewest places along `x` a zoomed view shows.
const FEWEST: f32 = 3.0;

/// How much a zoom key zooms by.
const ZOOM_STEP: f32 = 1.5;

/// How far, in points, a wheel turns to zoom by a factor of `e`.
const WHEEL_ZOOM: f32 = 240.0;

/// How much of a view Page Up and Page Down move it by.
const PAGE: f32 = 0.8;

/// The gutter a radial bar chart names its rings in, against its side.
const GUTTER: f32 = 0.5;

/// What a chart's readout reads, as its handlers are told it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartPoint {
    /// The series, for a scatter's or a bubble chart's dot and for a part
    /// of a round chart or a funnel; `None` for a place along `x` (or a
    /// radar's spoke), which every series is read at.
    pub series: Option<usize>,
    /// The category or the place along `x` (in order of `x`), a radar's
    /// spoke, the dot's index in its series, or `0` for a part.
    pub index: usize,
}

type OnSelect = Box<dyn FnMut(&mut EventCx<'_>, ChartPoint)>;
type XFormat = Rc<dyn Fn(f64) -> String>;
type TickFormat = Rc<dyn Fn(f64, f64) -> String>;

/// A chart of [`Series`]. Construct one with [`line_chart`], [`area_chart`],
/// [`bar_chart`], [`scatter_chart`], [`candlestick_chart`], [`ohlc_chart`],
/// [`bubble_chart`], [`pie_chart`], [`donut_chart`], [`radial_bar_chart`],
/// [`funnel_chart`] or [`radar_chart`].
///
/// Invalidation: pointing at another place moves the readout and the mark
/// (`PAINT`, `LAYOUT` for the readout); a pan or a zoom changes the plot's
/// view (`PAINT`, never its data) and relabels the axes; hiding a series,
/// or new data through its [`ChartHandle`], redraws the plot and rebuilds
/// the axis labels; a resize repaints the plot, which draws into whatever
/// box it is given.
pub struct Chart {
    label: String,
    kind: ChartKind,
    series: Vec<Series>,
    categories: Option<Vec<String>>,
    stacked: bool,
    smooth: bool,
    trend: bool,
    guides: bool,
    zoomable: bool,
    y_range: Option<(f64, f64)>,
    legend: Option<bool>,
    max_x_labels: usize,
    style: ChartStyle,
    x_format: XFormat,
    y_format: TickFormat,
    value_format: XFormat,
    on_select: RefCell<Option<OnSelect>>,
    /// The handle `build` binds, when the app minted one up front.
    handle: Option<ChartHandle>,
}

fn chart(kind: ChartKind, label: impl Into<String>, series: Vec<Series>) -> Chart {
    Chart {
        label: label.into(),
        kind,
        series,
        categories: None,
        stacked: false,
        smooth: false,
        trend: false,
        guides: false,
        zoomable: false,
        y_range: None,
        legend: None,
        max_x_labels: 12,
        style: ChartStyle::light(),
        x_format: Rc::new(format_value),
        y_format: Rc::new(format_tick),
        value_format: Rc::new(format_value),
        on_select: RefCell::new(None),
        handle: None,
    }
}

/// A line chart named `label` of `series`: a line through each, and a
/// crosshair reading every series at the place along `x` it is at.
pub fn line_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Line, label, series)
}

/// An area chart: lines over a wash of their color down to zero, or
/// stacked one on another.
pub fn area_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Area, label, series)
}

/// A bar chart: a bar per series in each category, side by side or
/// stacked, grown from zero.
pub fn bar_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Bar, label, series)
}

/// A scatter chart: a dot at each point, the nearest read.
pub fn scatter_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Scatter, label, series)
}

/// A candlestick chart: each [`series_ohlc`](crate::series_ohlc) a run of
/// candles — a body from the open to the close over a wick from the low to
/// the high, in the rising or the falling color — and any other series a
/// line over them (a moving average, say). Too many to tell apart, the
/// candles in each few points merge into one.
pub fn candlestick_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Candlestick, label, series)
}

/// An OHLC chart: candles as a stroke from the low to the high, the open a
/// tick to its start side and the close one to its end side.
pub fn ohlc_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Ohlc, label, series)
}

/// A bubble chart of [`series_sized`](crate::series_sized): a washed,
/// edged circle at each point, its area as its size is against the others'.
pub fn bubble_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Bubble, label, series)
}

/// A pie chart of [`parts`](crate::parts): a wedge per part, its share of
/// the total, clockwise from the top in the order given.
pub fn pie_chart(label: impl Into<String>, parts: Vec<Series>) -> Chart {
    chart(ChartKind::Pie, label, parts)
}

/// A donut chart: a pie with a hole, the total — or the part the readout is
/// on — read in the middle.
pub fn donut_chart(label: impl Into<String>, parts: Vec<Series>) -> Chart {
    chart(ChartKind::Donut, label, parts)
}

/// A radial bar chart: a ring per part from the rim in, each arc its share
/// of a full turn (the largest part's, or the top of
/// [`y_range`](Chart::y_range)), named in a gutter at its start.
pub fn radial_bar_chart(label: impl Into<String>, parts: Vec<Series>) -> Chart {
    chart(ChartKind::RadialBar, label, parts)
}

/// A funnel chart: a band per stage top to bottom, each as wide as its part
/// against the widest, its side sloping to meet the next; the readout reads
/// what share of the first stage reached it.
pub fn funnel_chart(label: impl Into<String>, parts: Vec<Series>) -> Chart {
    chart(ChartKind::Funnel, label, parts)
}

/// A radar chart: a spoke per category, the first straight up, and a face
/// per series joining its values on them, over a web of round rings.
pub fn radar_chart(label: impl Into<String>, series: Vec<Series>) -> Chart {
    chart(ChartKind::Radar, label, series)
}

impl Chart {
    /// Name the places along `x` (a radar's spokes): the series' values
    /// fall one per category.
    pub fn categories(mut self, categories: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.categories = Some(categories.into_iter().map(Into::into).collect());
        self
    }

    /// Stack the series one on another (areas and bars).
    pub fn stacked(mut self) -> Self {
        self.stacked = true;
        self
    }

    /// Run lines through their points in a smooth curve that never
    /// overshoots them.
    pub fn smooth(mut self) -> Self {
        self.smooth = true;
        self
    }

    /// Draw each series' trend over it: a dashed line of least squares
    /// through its values (not over stacked series).
    pub fn trend(mut self) -> Self {
        self.trend = true;
        self
    }

    /// Draw dashed guides at the highest and the lowest value in view, each
    /// labelled with its value, following a pan or a zoom.
    pub fn guides(mut self) -> Self {
        self.guides = true;
        self
    }

    /// Let the chart pan and zoom along `x`, held to its data: a wheel or a
    /// pinch zooms about the pointer, a drag or a sideways scroll pans, and
    /// with the keyboard `+` and `-` zoom about the readout, Page Up and
    /// Page Down pan, `0` shows everything again, and the readout carries
    /// the view along as it moves. `y` fits what is in view.
    pub fn zoomable(mut self) -> Self {
        self.zoomable = true;
        self
    }

    /// Run the `y` axis over `lo..hi` (rounded out to round ticks) whatever
    /// the data; a radial bar's or a radar's rim stands for `hi`.
    pub fn y_range(mut self, lo: f64, hi: f64) -> Self {
        self.y_range = Some((lo, hi));
        self
    }

    /// Show the legend, or not; by default it shows for two series or more.
    pub fn legend(mut self, legend: bool) -> Self {
        self.legend = Some(legend);
        self
    }

    /// Label no more than `count` places along `x`, every few if there are
    /// more.
    pub fn max_x_labels(mut self, count: usize) -> Self {
        self.max_x_labels = count.max(1);
        self
    }

    /// Write numbers along `x` (and the readout's place) with `format`.
    pub fn x_format(mut self, format: impl Fn(f64) -> String + 'static) -> Self {
        self.x_format = Rc::new(format);
        self
    }

    /// Write the ticks along `y` with `format(value, step)`.
    pub fn y_format(mut self, format: impl Fn(f64, f64) -> String + 'static) -> Self {
        self.y_format = Rc::new(format);
        self
    }

    /// Write the values the readout reads with `format`.
    pub fn value_format(mut self, format: impl Fn(f64) -> String + 'static) -> Self {
        self.value_format = Rc::new(format);
        self
    }

    /// Run `handler` with what the readout reads when it is pressed or
    /// Enter is pressed on it.
    pub fn on_select(
        mut self,
        handler: impl FnMut(&mut EventCx<'_>, ChartPoint) + 'static,
    ) -> Self {
        self.on_select = RefCell::new(Some(Box::new(handler)));
        self
    }

    /// Replace the whole [`ChartStyle`].
    pub fn style(mut self, style: ChartStyle) -> Self {
        self.style = style;
        self
    }

    /// Set the chart's own size within its parent.
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`](viso_ui::BuildCx::handle)
    /// before the control is built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: ChartHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the control into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> ChartHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// What the readout reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hover {
    /// A place along `x`, or a radar's spoke.
    Station(usize),
    /// A scatter's or a bubble's dot: the column of its series, and its
    /// index there.
    Dot(usize, usize),
    /// A part of a round chart or a funnel.
    Part(usize),
}

/// What a frame's structure pass applies, set by the handlers.
mod pending {
    pub const DATA: u8 = 1;
    pub const LEGEND: u8 = 1 << 1;
    pub const HOVER: u8 = 1 << 2;
    pub const VIEW: u8 = 1 << 3;
}

#[derive(Debug, Clone, Copy)]
struct Nodes {
    root: NodeId,
    plot: NodeId,
    y_axis: Option<NodeId>,
    x_axis: Option<NodeId>,
    overlay: NodeId,
    tooltip: NodeId,
    legend: Option<NodeId>,
    revision: StateId,
}

/// A chart's state, shared by its handlers, its structure hook and its
/// handle.
struct State {
    label: String,
    kind: ChartKind,
    stacked: bool,
    smooth: bool,
    trend: bool,
    guides: bool,
    zoomable: bool,
    y_range: Option<(f64, f64)>,
    legend: Option<bool>,
    max_x_labels: usize,
    style: ChartStyle,
    x_format: XFormat,
    y_format: TickFormat,
    value_format: XFormat,
    /// A round figure's side, in points, and a radial bar's gutter.
    side: f32,
    gutter: f32,
    series: RefCell<Vec<Series>>,
    categories: RefCell<Option<Vec<String>>>,
    hidden: RefCell<Vec<bool>>,
    model: RefCell<Model>,
    /// The span of the plot's unit square in view across, and what that
    /// view frames.
    view: Cell<(f32, f32)>,
    framing: RefCell<Framing>,
    hover: Cell<Option<Hover>>,
    nodes: Cell<Option<Nodes>>,
    pending: Cell<u8>,
    on_select: RefCell<Option<OnSelect>>,
}

impl State {
    fn work_out(&self) -> Model {
        let series = self.series.borrow();
        let categories = self.categories.borrow();
        let hidden = self.hidden.borrow();
        let x_format = &*self.x_format;
        let y_format = &*self.y_format;
        model(&Spec {
            kind: self.kind,
            series: &series,
            categories: categories.as_deref(),
            hidden: &hidden,
            stacked: self.stacked,
            smooth: self.smooth,
            trend: self.trend,
            y_range: self.y_range,
            style: &self.style,
            max_x_labels: self.max_x_labels,
            x_format,
            y_format,
        })
    }

    /// Frame the model for the view.
    fn reframe(&self) {
        let (x0, x1) = self.view.get();
        let framing = frame(
            &self.model.borrow(),
            &Window {
                x0,
                x1,
                fit_y: self.y_range.is_none(),
                guides: self.guides && self.kind.is_cartesian(),
                style: &self.style,
                max_x_labels: self.max_x_labels,
                x_format: &*self.x_format,
                y_format: &*self.y_format,
            },
        );
        *self.framing.borrow_mut() = framing;
    }

    fn shows_legend(&self) -> bool {
        self.legend.unwrap_or(self.series.borrow().len() > 1)
    }

    /// Ask the next structure pass to apply `what`.
    fn ask(&self, ev: &mut EventCx<'_>, what: u8) {
        let Some(nodes) = self.nodes.get() else {
            return;
        };
        self.pending.set(self.pending.get() | what);
        let n = match ev.get(nodes.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(nodes.revision, StateValue::Int(n.wrapping_add(1)));
    }

    /// Read `hover`, redrawing the mark and the readout if it moved.
    fn point_at(&self, ev: &mut EventCx<'_>, hover: Option<Hover>) {
        if self.hover.get() != hover {
            self.hover.set(hover);
            self.ask(ev, pending::HOVER);
        }
    }

    fn told(&self, hover: Hover) -> ChartPoint {
        let model = self.model.borrow();
        match hover {
            Hover::Station(index) => ChartPoint {
                series: None,
                index,
            },
            Hover::Dot(column, index) => ChartPoint {
                series: model.scatter.get(column).map(|c| c.0),
                index,
            },
            Hover::Part(i) => ChartPoint {
                series: model.parts.get(i).map(|p| p.series),
                index: 0,
            },
        }
    }

    fn select(&self, ev: &mut EventCx<'_>) {
        let Some(hover) = self.hover.get() else {
            return;
        };
        let told = self.told(hover);
        let handler = self.on_select.borrow_mut().take();
        if let Some(mut handler) = handler {
            handler(ev, told);
            let mut slot = self.on_select.borrow_mut();
            if slot.is_none() {
                *slot = Some(handler);
            }
        }
    }

    fn toggle(&self, ev: &mut EventCx<'_>, index: usize) {
        {
            let mut hidden = self.hidden.borrow_mut();
            if hidden.len() <= index {
                hidden.resize(index + 1, false);
            }
            hidden[index] = !hidden[index];
        }
        self.hover.set(None);
        self.ask(ev, pending::DATA | pending::HOVER);
    }

    /// The narrowest view: a few places along `x`.
    fn narrowest(&self) -> f32 {
        let model = self.model.borrow();
        let n = if model.kind.is_dotted() {
            model.scatter.iter().map(|s| s.1.len()).sum::<usize>()
        } else {
            model.stations.len()
        };
        (FEWEST / n.max(1) as f32).clamp(1e-5, 1.0)
    }

    /// `x0..x1` held to the data and no narrower than a few places.
    fn held(&self, x0: f32, x1: f32) -> (f32, f32) {
        let w = (x1 - x0).clamp(self.narrowest(), 1.0);
        let x0 = x0.clamp(0.0, 1.0 - w);
        (x0, x0 + w)
    }

    /// Show `x0..x1` of the plot's unit square, held to the data.
    fn set_view(&self, ev: &mut EventCx<'_>, x0: f32, x1: f32) {
        if !(x0.is_finite() && x1.is_finite()) {
            return;
        }
        let view = self.held(x0, x1);
        if view != self.view.get() {
            self.view.set(view);
            self.ask(ev, pending::VIEW | pending::HOVER);
        }
    }

    /// Zoom by `factor` (under one zooms in) about `at`, keeping it where it
    /// is across the box.
    fn zoom_about(&self, ev: &mut EventCx<'_>, factor: f32, at: f32) {
        let (x0, x1) = self.view.get();
        let w = x1 - x0;
        let nw = (w * factor).clamp(self.narrowest(), 1.0);
        let f = if w > 0.0 { (at - x0) / w } else { 0.5 };
        let x0 = at - f * nw;
        self.set_view(ev, x0, x0 + nw);
    }

    /// Move the view `by` of the unit square along.
    fn pan_by(&self, ev: &mut EventCx<'_>, by: f32) {
        let (x0, x1) = self.view.get();
        self.set_view(ev, x0 + by, x1 + by);
    }

    /// Where along the unit square the readout is, if it is on a place.
    fn hover_x(&self) -> Option<f32> {
        let model = self.model.borrow();
        match self.hover.get()? {
            Hover::Station(k) => model.stations.get(k).copied(),
            Hover::Dot(c, k) => model.scatter.get(c)?.1.get(k).map(|d| d.at.x),
            Hover::Part(_) => None,
        }
    }

    /// Bring the readout's place into view.
    fn follow(&self, ev: &mut EventCx<'_>) {
        if !self.zoomable {
            return;
        }
        let Some(x) = self.hover_x() else {
            return;
        };
        let (x0, x1) = self.view.get();
        let w = x1 - x0;
        let margin = w * 0.05;
        if x < x0 + margin {
            self.set_view(ev, x - margin, x - margin + w);
        } else if x > x1 - margin {
            self.set_view(ev, x + margin - w, x + margin);
        }
    }

    /// What the chart says of itself beyond its name: its total, its
    /// trends, and what part of its data is in view.
    fn summary(&self) -> String {
        let model = self.model.borrow();
        let series = self.series.borrow();
        let value = &*self.value_format;
        let mut said = Vec::new();
        if matches!(self.kind, ChartKind::Pie | ChartKind::Donut) {
            said.push(format!("Total {}", value(model.total)));
        }
        for t in &model.trends {
            let per = if model.categorical { "step" } else { "unit" };
            let sign = if t.slope >= 0.0 { "+" } else { "" };
            said.push(format!(
                "{} trend {sign}{} per {per}",
                series[t.series].name,
                value(t.slope)
            ));
        }
        let (x0, x1) = self.view.get();
        if x0 > 0.0 || x1 < 1.0 {
            let (a, b) = stations_in(&model.stations, x0, x1);
            if b > a {
                let label = |k| {
                    model
                        .station_labels
                        .get(k, &*self.x_format)
                        .unwrap_or_default()
                };
                said.push(format!("Showing {} to {}", label(a), label(b - 1)));
            }
        }
        said.join("; ")
    }

    fn semantics(&self) -> Semantics {
        let mut s = Semantics::role(Role::Group).with_label(self.label.clone());
        let summary = self.summary();
        if !summary.is_empty() {
            s = s.with_value(summary);
        }
        if self.zoomable {
            s = s.with_hint("Plus and minus zoom, Page Up and Page Down pan, 0 shows all");
        }
        s
    }
}

viso_ui::control_handle! {
    /// A built [`Chart`], to give it new data or move its view.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct ChartHandle;
}

impl ChartHandle {
    /// Draw `series` in place of what it draws. Series keep their colors by
    /// their place; a hidden series stays hidden.
    pub fn set_series(self, ev: &mut EventCx<'_>, series: Vec<Series>) {
        if let Some(parts) = ev.control::<ChartParts>(self.0) {
            parts.set_series(ev, series);
        }
    }

    /// Name the places along `x` anew, or none.
    pub fn set_categories(self, ev: &mut EventCx<'_>, categories: Option<Vec<String>>) {
        if let Some(parts) = ev.control::<ChartParts>(self.0) {
            parts.set_categories(ev, categories);
        }
    }

    /// Show `from..to` of the data along `x`, fractions of its whole run
    /// (`0..1` shows all), held to the data.
    pub fn set_view(self, ev: &mut EventCx<'_>, from: f32, to: f32) {
        if let Some(parts) = ev.control::<ChartParts>(self.0) {
            parts.0.set_view(ev, from, to);
        }
    }

    /// The part of the data in view along `x`, as fractions of its whole run.
    pub fn view(self, cx: &impl Controls) -> (f32, f32) {
        match cx.control::<ChartParts>(self.0) {
            Some(parts) => parts.0.view.get(),
            None => (0.0, 1.0),
        }
    }

    /// What the readout reads, if it shows.
    pub fn hovered(self, cx: &impl Controls) -> Option<ChartPoint> {
        match cx.control::<ChartParts>(self.0) {
            Some(parts) => parts.hovered(),
            None => None,
        }
    }

    /// Whether series `index` is hidden from the legend.
    pub fn is_hidden(self, cx: &impl Controls, index: usize) -> bool {
        match cx.control::<ChartParts>(self.0) {
            Some(parts) => parts.is_hidden(index),
            None => false,
        }
    }
}

/// What a built control's handlers and its [`ChartHandle`] share.
#[derive(Clone)]
struct ChartParts(Rc<State>);

impl ChartParts {
    /// Draw `series` in place of what it draws. Series keep their colors by
    /// their place; a hidden series stays hidden.
    pub fn set_series(&self, ev: &mut EventCx<'_>, series: Vec<Series>) {
        let state = &self.0;
        let relabel = {
            let was = state.series.borrow();
            was.len() != series.len() || was.iter().zip(&series).any(|(a, b)| a.name != b.name)
        };
        *state.series.borrow_mut() = series;
        state.hover.set(None);
        let legend = if relabel { pending::LEGEND } else { 0 };
        state.ask(ev, pending::DATA | pending::HOVER | legend);
    }

    /// Name the places along `x` anew, or none.
    pub fn set_categories(&self, ev: &mut EventCx<'_>, categories: Option<Vec<String>>) {
        *self.0.categories.borrow_mut() = categories;
        self.0.hover.set(None);
        self.0.ask(ev, pending::DATA | pending::HOVER);
    }

    /// What the readout reads, if it shows.
    pub fn hovered(&self) -> Option<ChartPoint> {
        self.0.hover.get().map(|h| self.0.told(h))
    }

    /// Whether series `index` is hidden from the legend.
    pub fn is_hidden(&self, index: usize) -> bool {
        self.0.hidden.borrow().get(index).copied().unwrap_or(false)
    }
}

const FIT: Sizing = Sizing {
    width: Length::Fit,
    height: Length::Fit,
};

/// The height of a line of the chart's text.
fn line_height(style: &ChartStyle) -> f32 {
    (style.font_size * 1.4).round()
}

/// The height of the `x` axis under the plot.
fn x_axis_height(style: &ChartStyle) -> f32 {
    line_height(style) + 6.0
}

fn flex(axis: Axis, size: Sizing) -> FlexStyle {
    FlexStyle {
        axis,
        size,
        align: Align::Stretch,
        justify: Justify::Start,
        ..FlexStyle::default()
    }
}

fn pinned(
    top: Option<Span>,
    start: Option<Span>,
    end: Option<Span>,
    bottom: Option<Span>,
) -> Placement {
    Placement::Absolute(AbsoluteInsets {
        top,
        end,
        bottom,
        start,
    })
}

/// A round figure's side: the chart's height less its legend's, or a
/// default for a chart whose height its parent sets.
fn figure_side(style: &ChartStyle, legend: bool) -> f32 {
    let h = match style.size.height {
        Length::Fixed(h) => h,
        _ => 240.0,
    };
    let legend = if legend {
        line_height(style) + 8.0
    } else {
        0.0
    };
    (h - legend).max(48.0)
}

impl Component for Chart {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style;
        let shows_legend = self.legend.unwrap_or(self.series.len() > 1);
        let side = figure_side(&style, shows_legend);
        let state = Rc::new(State {
            label: self.label.clone(),
            kind: self.kind,
            stacked: self.stacked,
            smooth: self.smooth,
            trend: self.trend,
            guides: self.guides,
            zoomable: self.zoomable && self.kind.is_cartesian(),
            y_range: self.y_range,
            legend: self.legend,
            max_x_labels: self.max_x_labels,
            style,
            x_format: Rc::clone(&self.x_format),
            y_format: Rc::clone(&self.y_format),
            value_format: Rc::clone(&self.value_format),
            side,
            gutter: if self.kind == ChartKind::RadialBar {
                (side * GUTTER).round()
            } else {
                0.0
            },
            series: RefCell::new(self.series.clone()),
            categories: RefCell::new(self.categories.clone()),
            hidden: RefCell::new(vec![false; self.series.len()]),
            model: RefCell::new(Model::empty(self.kind)),
            view: Cell::new((0.0, 1.0)),
            framing: RefCell::new(Framing {
                view: PlotView::FULL,
                grid: viso_ui::PlotGrid::default(),
                y_labels: Vec::new(),
                x_labels: Vec::new(),
                guides: Vec::new(),
            }),
            hover: Cell::new(None),
            nodes: Cell::new(None),
            pending: Cell::new(0),
            on_select: RefCell::new(self.on_select.borrow_mut().take()),
        });
        *state.model.borrow_mut() = state.work_out();
        state.reframe();
        let revision = cx.state(StateValue::Int(0));
        let mut built = Built::default();
        let root = cx.flex(
            FlexStyle {
                gap: 8.0,
                ..flex(Axis::Column, style.size)
            },
            |cx| {
                if state.shows_legend() {
                    built.legend = Some(
                        cx.flex(
                            FlexStyle {
                                gap: 16.0,
                                align: Align::Center,
                                ..flex(Axis::Row, FIT)
                            },
                            |cx| build_legend(&state, cx),
                        )
                        .id(),
                    );
                }
                if state.kind.is_cartesian() {
                    build_cartesian(&state, cx, &mut built);
                } else {
                    build_figure(&state, cx, &mut built);
                }
            },
        );
        cx.focusable(root, true);
        cx.semantics(root, state.semantics());
        let keys = Rc::clone(&state);
        cx.on_key(root, move |ev| key(&keys, ev));
        if let Some(area) = built.area {
            let pointer = Rc::clone(&state);
            cx.on_pointer(area, move |ev| pointer_at(&pointer, ev));
            if state.zoomable {
                cx.draggable(area, true);
                cx.takes_wheel(area, true);
                cx.pinchable(area, true);
                cx.cursor(area, CursorIcon::Grab);
            }
        }
        let (Some(plot), Some(overlay), Some(tooltip)) = (built.plot, built.overlay, built.tooltip)
        else {
            return;
        };
        state.nodes.set(Some(Nodes {
            root: root.id(),
            plot,
            y_axis: built.y_axis,
            x_axis: built.x_axis,
            overlay,
            tooltip,
            legend: built.legend,
            revision,
        }));
        let hook = Rc::clone(&state);
        cx.structure(|s| {
            s.store.add_structure_hook(plot, [revision], move |s, _| {
                if s.store.arena().is_live(plot) {
                    apply(&hook, s);
                }
            });
        });
        if let Some(bound) = self.handle {
            cx.bind_control(bound.0, root.id(), Rc::new(ChartParts(Rc::clone(&state))));
        }
    }
}

/// The nodes a chart's build makes that its passes reach again.
#[derive(Default)]
struct Built {
    area: Option<viso_ui::Handle>,
    plot: Option<NodeId>,
    y_axis: Option<NodeId>,
    x_axis: Option<NodeId>,
    overlay: Option<NodeId>,
    tooltip: Option<NodeId>,
    legend: Option<NodeId>,
}

/// The plot as built: the model's layers in the view's frame.
fn framed_plot(state: &State) -> viso_ui::Plot {
    let model = state.model.borrow();
    let framing = state.framing.borrow();
    viso_ui::Plot {
        grid: if state.kind.is_cartesian() {
            framing.grid.clone()
        } else {
            viso_ui::PlotGrid::default()
        },
        view: framing.view,
        guides: framing.plot_guides(&state.style),
        ..model.plot.clone()
    }
}

/// The readout's box, hidden until it reads something.
fn build_tooltip(state: &State, cx: &mut BuildCx<'_>) -> NodeId {
    let style = state.style;
    cx.place(pinned(Some(Span::ZERO), Some(Span::ZERO), None, None));
    let tip = cx.flex(
        FlexStyle {
            gap: 4.0,
            padding: Inset {
                left: 10.0,
                right: 10.0,
                top: 8.0,
                bottom: 8.0,
            },
            style: BoxStyle {
                radius: 6.0,
                border: viso_ui::Border {
                    width: 1.0,
                    color: style.tooltip_border,
                },
                ..BoxStyle::solid(style.tooltip)
            },
            ..flex(Axis::Column, FIT)
        },
        |_| {},
    );
    cx.shadow(
        tip,
        Shadow::below(Rgba::new(0.0, 0.0, 0.0, 0.12), 4.0, 12.0),
    );
    cx.set_hidden(tip, true);
    cx.semantics(
        tip,
        Semantics::role(Role::Status).with_live(LiveRegion::Polite),
    );
    tip.id()
}

/// A layer over the plot as big as it, for the labels drawn on it.
fn build_overlay_node(state: &Rc<State>, cx: &mut BuildCx<'_>) -> NodeId {
    let zero = Some(Span::ZERO);
    cx.place(pinned(zero, zero, zero, zero));
    cx.absolute(
        AbsoluteStyle {
            size: Sizing::fill(),
            ..AbsoluteStyle::default()
        },
        |cx| build_overlay(state, cx),
    )
    .id()
}

/// The axes and the plot of a chart against `x` and `y`.
fn build_cartesian(state: &Rc<State>, cx: &mut BuildCx<'_>, built: &mut Built) {
    let style = state.style;
    let lh = line_height(&style);
    let axis_h = x_axis_height(&style);
    cx.flex(
        FlexStyle {
            gap: 8.0,
            ..flex(Axis::Row, Sizing::fill())
        },
        |cx| {
            built.y_axis = Some(
                cx.flex(
                    FlexStyle {
                        align: Align::End,
                        padding: Inset {
                            bottom: axis_h,
                            ..Inset::default()
                        },
                        ..flex(
                            Axis::Column,
                            Sizing {
                                width: Length::Fit,
                                height: Length::fill(),
                            },
                        )
                    },
                    |cx| build_y_labels(state, cx),
                )
                .id(),
            );
            cx.flex(flex(Axis::Column, Sizing::fill()), |cx| {
                let area = cx.absolute(
                    AbsoluteStyle {
                        padding: Inset {
                            top: lh / 2.0,
                            bottom: lh / 2.0,
                            ..Inset::default()
                        },
                        size: Sizing::fill(),
                        style: BoxStyle::NONE,
                    },
                    |cx| {
                        let zero = Some(Span::ZERO);
                        cx.place(pinned(zero, zero, zero, zero));
                        built.plot = Some(cx.plot(Sizing::fill(), framed_plot(state)).id());
                        built.overlay = Some(build_overlay_node(state, cx));
                        built.tooltip = Some(build_tooltip(state, cx));
                    },
                );
                built.area = Some(area);
                built.x_axis = Some(
                    cx.absolute(
                        AbsoluteStyle {
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fixed(axis_h),
                            },
                            ..AbsoluteStyle::default()
                        },
                        |cx| build_x_labels(state, cx),
                    )
                    .id(),
                );
            });
        },
    );
}

/// The figure of a round chart (a square, and a radial bar's gutter) or a
/// funnel (all the room), centered.
fn build_figure(state: &Rc<State>, cx: &mut BuildCx<'_>, built: &mut Built) {
    let side = state.side;
    let size = if state.kind.is_round() {
        Sizing::fixed(side + state.gutter, side)
    } else {
        Sizing::fill()
    };
    cx.flex(
        FlexStyle {
            justify: Justify::Center,
            align: Align::Center,
            ..flex(Axis::Row, Sizing::fill())
        },
        |cx| {
            let area = cx.absolute(
                AbsoluteStyle {
                    size,
                    style: BoxStyle::NONE,
                    ..AbsoluteStyle::default()
                },
                |cx| {
                    let zero = Some(Span::ZERO);
                    let (plot_size, start) = if state.kind.is_round() {
                        (Sizing::fixed(side, side), Span::dp(state.gutter))
                    } else {
                        (Sizing::fill(), Span::ZERO)
                    };
                    let end = (!state.kind.is_round()).then_some(Span::ZERO);
                    cx.place(pinned(zero, Some(start), end, end));
                    built.plot = Some(cx.plot(plot_size, framed_plot(state)).id());
                    built.overlay = Some(build_overlay_node(state, cx));
                    built.tooltip = Some(build_tooltip(state, cx));
                },
            );
            built.area = Some(area);
        },
    );
}

fn axis_label(style: &ChartStyle, text: String, align: TextAlign) -> viso_widgets::Label {
    label(text)
        .font_size(style.font_size)
        .color(style.muted)
        .line_height(line_height(style))
        .align(align)
        .ellipsis()
}

/// The `y` axis's labels, top to bottom.
fn build_y_labels(state: &State, cx: &mut BuildCx<'_>) {
    let style = state.style;
    let framing = state.framing.borrow();
    for (k, text) in framing.y_labels.iter().rev().enumerate() {
        // Even room between the labels: the first at the top, the last at
        // the bottom, each on its tick.
        if k > 0 {
            cx.leaf(LeafStyle {
                size: Sizing {
                    width: Length::Fixed(0.0),
                    height: Length::fill(),
                },
                style: BoxStyle::NONE,
            });
        }
        axis_label(&style, text.clone(), TextAlign::End)
            .size(Sizing {
                width: Length::Fit,
                height: Length::Fixed(line_height(&style)),
            })
            .build(cx);
    }
}

/// The `x` axis's labels, each centered under its place.
fn build_x_labels(state: &State, cx: &mut BuildCx<'_>) {
    let style = state.style;
    let framing = state.framing.borrow();
    for l in &framing.x_labels {
        if !(-1e-3..=1.0 + 1e-3).contains(&l.center) {
            continue;
        }
        cx.place(pinned(
            Some(Span::dp(6.0)),
            Some(Span {
                fixed: 0.0,
                pct: l.center - l.width / 2.0,
            }),
            None,
            None,
        ));
        axis_label(&style, l.text.clone(), TextAlign::Center)
            .size(Sizing {
                width: Length::Relative {
                    fixed: 0.0,
                    pct: l.width,
                },
                height: Length::Fixed(line_height(&style)),
            })
            .build(cx);
    }
}

/// A label of `text` in a box `w` by one line, centered on the point
/// `(fx, fy)` of the box it lies in (fractions from the start edge and the
/// top), aligned `align`.
#[allow(clippy::too_many_arguments)]
fn label_at(
    cx: &mut BuildCx<'_>,
    style: &ChartStyle,
    text: String,
    color: Rgba,
    bold: bool,
    (fx, fy): (f32, f32),
    w: f32,
    align: TextAlign,
) {
    let lh = line_height(style);
    let dx = match align {
        TextAlign::Start => 0.0,
        TextAlign::End => -w,
        _ => -w / 2.0,
    };
    cx.place(pinned(
        Some(Span {
            fixed: -lh / 2.0,
            pct: fy,
        }),
        Some(Span { fixed: dx, pct: fx }),
        None,
        None,
    ));
    let mut l = label(text)
        .font_size(style.font_size)
        .color(color)
        .line_height(lh)
        .align(align)
        .ellipsis()
        .size(Sizing::fixed(w, lh));
    if bold {
        l = l.weight(FontWeight(600));
    }
    l.build(cx);
}

/// The labels over the plot: a guide's value, a wedge's share, a donut's
/// total, a ring's or a spoke's name, a funnel band's stage.
fn build_overlay(state: &State, cx: &mut BuildCx<'_>) {
    let style = state.style;
    let model = state.model.borrow();
    let series = state.series.borrow();
    let value = &*state.value_format;
    let lh = line_height(&style);
    let side = state.side;
    // Where a point `f` of the radius out at `turn` falls in the figure, as
    // fractions of its width and height.
    let radius = |inset: f32| side / 2.0 - inset;
    let at = |turn: f32, d: f32| -> (f32, f32) {
        let a = turn * TAU;
        let w = side + state.gutter;
        (
            (state.gutter + side / 2.0 + d * a.sin()) / w,
            0.5 - d * a.cos() / side,
        )
    };
    match state.kind {
        ChartKind::Pie | ChartKind::Donut => {
            let r = radius(style.pull);
            for part in &model.parts {
                let span = part.end - part.start;
                let mid = (part.start + part.end) * 0.5;
                let ring = if part.inner > 0.0 {
                    (part.inner + part.outer) * 0.5
                } else {
                    0.62
                };
                let band = (part.outer - part.inner) * r;
                // A sliver gets no words rather than words spilling over.
                if span <= 0.0 || span * TAU * ring * r < 34.0 || band < lh + 2.0 {
                    continue;
                }
                let color = Model::color(&series, &style, part.series);
                let text = format!("{:.0}%", part.share * 100.0);
                let ink = style.ink_on(color);
                label_at(
                    cx,
                    &style,
                    text,
                    ink,
                    true,
                    at(mid, ring * r),
                    40.0,
                    TextAlign::Center,
                );
            }
            if state.kind == ChartKind::Donut {
                let hovered = match state.hover.get() {
                    Some(Hover::Part(i)) => model.parts.get(i),
                    _ => None,
                };
                let (big, small) = match hovered {
                    Some(p) => (value(p.value), series[p.series].name.clone()),
                    None => (value(model.total), "Total".to_owned()),
                };
                let w = (style.hole * r * 1.6).max(32.0);
                let middle = at(0.0, 0.0);
                let up = lh * 0.5 / side;
                label_at(
                    cx,
                    &style,
                    big,
                    style.text,
                    true,
                    (middle.0, middle.1 - up),
                    w,
                    TextAlign::Center,
                );
                label_at(
                    cx,
                    &style,
                    small,
                    style.text_secondary,
                    false,
                    (middle.0, middle.1 + up),
                    w,
                    TextAlign::Center,
                );
            }
        }
        ChartKind::RadialBar => {
            let r = radius(0.0);
            let w = side + state.gutter;
            for part in &model.parts {
                let y = 0.5 - (part.inner + part.outer) * 0.5 * r / side;
                let text = format!("{}  {:.0}%", series[part.series].name, part.share * 100.0);
                // In the gutter, level with the ring's top, where its arc
                // starts.
                let room = (state.gutter - 8.0).max(8.0);
                label_at(
                    cx,
                    &style,
                    text,
                    Model::color(&series, &style, part.series),
                    false,
                    (room / w, y),
                    room,
                    TextAlign::End,
                );
            }
        }
        ChartKind::Radar => {
            let r = radius(model.inset);
            let n = model.station_labels.len();
            for (k, name) in model
                .station_labels
                .all(&*state.x_format)
                .into_iter()
                .enumerate()
            {
                let turn = k as f32 / n.max(1) as f32;
                let (s, c) = ((turn * TAU).sin(), (turn * TAU).cos());
                let d = r + 6.0 + lh * 0.5 * c.abs();
                let align = if s > 0.25 {
                    TextAlign::Start
                } else if s < -0.25 {
                    TextAlign::End
                } else {
                    TextAlign::Center
                };
                label_at(
                    cx,
                    &style,
                    name.clone(),
                    style.muted,
                    false,
                    at(turn, d),
                    96.0,
                    align,
                );
            }
        }
        ChartKind::Funnel => {
            let n = model.parts.len();
            let gap = style.gap * 2.0;
            for (k, part) in model.parts.iter().enumerate() {
                let narrow = part.start.min(part.end);
                if narrow <= 0.0 {
                    continue;
                }
                let nf = n as f32;
                cx.place(pinned(
                    Some(Span {
                        fixed: k as f32 * gap / nf,
                        pct: k as f32 / nf,
                    }),
                    Some(Span {
                        fixed: 0.0,
                        pct: (1.0 - narrow) / 2.0,
                    }),
                    None,
                    None,
                ));
                let color = Model::color(&series, &style, part.series);
                let text = format!("{} {}", series[part.series].name, value(part.value));
                cx.flex(
                    FlexStyle {
                        justify: Justify::Center,
                        align: Align::Center,
                        ..flex(
                            Axis::Column,
                            Sizing {
                                width: Length::Relative {
                                    fixed: 0.0,
                                    pct: narrow,
                                },
                                height: Length::Relative {
                                    fixed: -gap * (nf - 1.0) / nf,
                                    pct: 1.0 / nf,
                                },
                            },
                        )
                    },
                    |cx| {
                        label(text)
                            .font_size(style.font_size)
                            .color(style.ink_on(color))
                            .weight(FontWeight(600))
                            .line_height(lh)
                            .align(TextAlign::Center)
                            .ellipsis()
                            .size(Sizing {
                                width: Length::fill(),
                                height: Length::Fixed(lh),
                            })
                            .build(cx);
                    },
                );
            }
        }
        _ => {
            let framing = state.framing.borrow();
            for g in &framing.guides {
                let y = 1.0 - framing.view.up(g.y);
                if !(0.0..=1.0).contains(&y) {
                    continue;
                }
                // Above its line, or under it at the very top.
                let fixed = if y < 0.12 { 2.0 } else { -lh - 1.0 };
                cx.place(pinned(
                    Some(Span { fixed, pct: y }),
                    None,
                    Some(Span::dp(4.0)),
                    None,
                ));
                label(value(g.value))
                    .font_size(style.font_size)
                    .color(if g.high { style.up } else { style.down })
                    .weight(FontWeight(600))
                    .line_height(lh)
                    .build(cx);
            }
        }
    }
}

/// A short stroke, a square or a dot in a series' color, as its marks are.
fn key_mark(state: &State, cx: &mut BuildCx<'_>, color: Rgba, line: bool) {
    let (w, h, r) = match (state.kind, line) {
        (_, true) | (ChartKind::Line, _) => (12.0, 2.0, 0.0),
        (ChartKind::Scatter | ChartKind::Bubble, _) => (8.0, 8.0, 4.0),
        _ => (10.0, 10.0, 2.0),
    };
    cx.leaf(LeafStyle {
        size: Sizing::fixed(w, h),
        style: BoxStyle {
            radius: r,
            ..BoxStyle::solid(color)
        },
    });
}

/// The color a series' legend entry shows: a run of candles the rising
/// color.
fn key_color(state: &State, series: &[Series], i: usize) -> Rgba {
    if state.kind.has_candles() && series[i].candles.is_some() && series[i].color.is_none() {
        state.style.up
    } else {
        Model::color(series, &state.style, i)
    }
}

/// The legend: each series' mark and name, a press or Space hiding or
/// showing it.
fn build_legend(state: &Rc<State>, cx: &mut BuildCx<'_>) {
    let style = state.style;
    let series = state.series.borrow();
    let hidden = state.hidden.borrow();
    for (i, s) in series.iter().enumerate() {
        let color = key_color(state, &series, i);
        let shown = !hidden.get(i).copied().unwrap_or(false);
        let item = cx.flex(
            FlexStyle {
                gap: 6.0,
                align: Align::Center,
                ..flex(Axis::Row, FIT)
            },
            |cx| {
                let candles = state.kind.has_candles() && s.candles.is_some();
                key_mark(state, cx, color, state.kind.has_candles() && !candles);
                label(s.name.clone())
                    .font_size(style.font_size)
                    .color(style.text_secondary)
                    .build(cx);
            },
        );
        cx.focusable(item, true);
        cx.cursor(item, CursorIcon::Pointer);
        cx.semantics(
            item,
            Semantics::role(Role::CheckBox).with_label(s.name.clone()),
        );
        cx.semantic_state(item, SemanticState::checked(shown));
        cx.opacity(item, if shown { 1.0 } else { 0.4 });
        let press = Rc::clone(state);
        cx.on_pointer(item, move |ev| {
            if ev.phase() != DispatchPhase::Capture
                && let Some(p) = ev.pointer()
                && p.phase == PointerPhase::Up
                && (!ev.direct() || ev.still())
            {
                press.toggle(ev, i);
                ev.stop_propagation();
            }
        });
        let keys = Rc::clone(state);
        cx.on_key(item, move |ev| {
            if ev.phase() != DispatchPhase::Capture
                && let Some(k) = ev.key()
                && k.pressed
                && !k.repeat
                && matches!(k.key, Key::Space | Key::Enter)
            {
                keys.toggle(ev, i);
                ev.stop_propagation();
            }
        });
    }
}

/// Where a point a plot `w` by `h` puts at `(ux, uy)` (fractions across
/// from its start edge and up from its bottom) is about a round figure
/// `inset` points in: turns clockwise from the top, and fraction of the
/// radius out.
fn polar_at(ux: f32, uy: f32, w: f32, h: f32, inset: f32) -> (f32, f32) {
    let (dx, dy) = ((ux - 0.5) * w, (uy - 0.5) * h);
    let r = (w.min(h) * 0.5 - inset).max(1.0);
    let turn = (dx.atan2(dy) / TAU).rem_euclid(1.0);
    (turn, dx.hypot(dy) / r)
}

/// What the readout reads at fraction `(ux, uy)` of a plot `w` by `h`
/// showing `view`.
fn hover_at(model: &Model, view: PlotView, ux: f32, uy: f32, w: f32, h: f32) -> Option<Hover> {
    match model.kind {
        ChartKind::Pie | ChartKind::Donut => {
            let pull = match model.plot.layers.first() {
                Some(viso_ui::PlotLayer::Wedges { pull, .. }) => *pull,
                _ => 0.0,
            };
            let (turn, r) = polar_at(ux, uy, w, h, pull);
            // A wedge standing out reads as far as it stands.
            let reach = 1.0 + pull / (w.min(h) * 0.5 - pull).max(1.0);
            return model
                .parts
                .iter()
                .position(|p| {
                    p.end > p.start && r >= p.inner && r <= reach && turn >= p.start && turn < p.end
                })
                .map(Hover::Part);
        }
        ChartKind::RadialBar => {
            let (_, r) = polar_at(ux, uy, w, h, 0.0);
            return model
                .parts
                .iter()
                .position(|p| r >= p.inner - 0.02 && r <= p.outer + 0.02)
                .map(Hover::Part);
        }
        ChartKind::Radar => {
            let n = model.stations.len();
            let (turn, r) = polar_at(ux, uy, w, h, model.inset);
            if n == 0 || r > 1.15 {
                return None;
            }
            return Some(Hover::Station(((turn * n as f32).round() as usize) % n));
        }
        ChartKind::Funnel => {
            let n = model.parts.len();
            if n == 0 {
                return None;
            }
            let k = ((1.0 - uy) * n as f32).floor();
            if !(0.0..n as f32).contains(&k) {
                return None;
            }
            let part = &model.parts[k as usize];
            let half = part.start.max(part.end) * w * 0.5 + 8.0;
            return ((ux - 0.5).abs() * w <= half).then_some(Hover::Part(k as usize));
        }
        _ => {}
    }
    let x = view.x_at(ux);
    let y = view.y_at(uy);
    if model.kind.is_dotted() {
        let sx = w / (view.x1 - view.x0).max(f32::MIN_POSITIVE);
        let sy = h / (view.y1 - view.y0).max(f32::MIN_POSITIVE);
        let reach_x = (REACH + model.widest_dot) / sx;
        let mut best: Option<(f32, Hover)> = None;
        for (c, (_, dots)) in model.scatter.iter().enumerate() {
            // Only the dots within reach along x.
            let a = dots.partition_point(|d| d.at.x < x - reach_x);
            let b = dots.partition_point(|d| d.at.x <= x + reach_x);
            for (k, d) in dots[a..b].iter().enumerate() {
                let dist = ((d.at.x - x) * sx).hypot((d.at.y - y) * sy);
                // Inside a bubble counts as on it; the smaller one wins.
                let score = if model.kind == ChartKind::Bubble {
                    dist - d.radius
                } else {
                    dist
                };
                let reach = if model.kind == ChartKind::Bubble {
                    REACH * 0.5
                } else {
                    REACH
                };
                if score <= reach && best.is_none_or(|(b, _)| score < b) {
                    best = Some((score, Hover::Dot(c, a + k)));
                }
            }
        }
        return best.map(|b| b.1);
    }
    let n = model.stations.len();
    if n == 0 {
        return None;
    }
    let k = if model.categorical {
        ((x * n as f32).floor().max(0.0) as usize).min(n - 1)
    } else {
        let after = model.stations.partition_point(|&s| s < x);
        match (after.checked_sub(1), (after < n).then_some(after)) {
            (Some(a), Some(b)) => {
                if x - model.stations[a] <= model.stations[b] - x {
                    a
                } else {
                    b
                }
            }
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        }
    };
    Some(Hover::Station(k))
}

/// Where the pointer at `(px, py)` is across the plot `r` (from its start
/// edge) and up it.
fn plot_fraction(ev: &EventCx<'_>, r: viso_ui::Rect, px: f32, py: f32) -> (f32, f32) {
    let ux = if ev.reads_rtl() {
        (r.x + r.w - px) / r.w
    } else {
        (px - r.x) / r.w
    };
    (ux, 1.0 - (py - r.y) / r.h)
}

/// The wheel, a pinch or a drag on a chart that pans and zooms; whether it
/// was one.
fn view_gesture(state: &State, ev: &mut EventCx<'_>, nodes: Nodes) -> bool {
    let Some(r) = ev.rect_of(nodes.plot).filter(|r| r.w > 0.0 && r.h > 0.0) else {
        return false;
    };
    let (x0, x1) = state.view.get();
    let width = x1 - x0;
    // A move of `dx` points along the screen, as a move along the data.
    let along = |dx: f32, rtl: bool| if rtl { dx } else { -dx } / r.w * width;
    if let Some(w) = ev.wheel() {
        let (ux, _) = plot_fraction(ev, r, w.at.x, w.at.y);
        let at = x0 + ux.clamp(0.0, 1.0) * width;
        if w.delta.y.abs() >= w.delta.x.abs() {
            state.zoom_about(ev, (w.delta.y / WHEEL_ZOOM).exp(), at);
        } else {
            let by = -along(w.delta.x, ev.reads_rtl());
            state.pan_by(ev, by);
        }
        ev.stop_propagation();
        return true;
    }
    if let Some(p) = ev.pinch() {
        if matches!(p.phase, PinchPhase::Start | PinchPhase::Move) {
            let (ux, _) = plot_fraction(ev, r, p.focal.x, p.focal.y);
            let at = x0 + ux.clamp(0.0, 1.0) * width;
            if p.scale_delta > 0.0 {
                state.zoom_about(ev, 1.0 / p.scale_delta, at);
            }
            let by = along(p.pan.x, ev.reads_rtl());
            state.pan_by(ev, by);
        }
        ev.stop_propagation();
        return true;
    }
    if let Some(d) = ev.drag() {
        if matches!(d.phase, DragPhase::Start | DragPhase::Move) {
            let by = along(d.delta.x, ev.reads_rtl());
            state.pan_by(ev, by);
        }
        return true;
    }
    false
}

fn pointer_at(state: &State, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(nodes) = state.nodes.get() else {
        return;
    };
    if state.zoomable && view_gesture(state, ev, nodes) {
        return;
    }
    let Some(p) = ev.pointer().copied() else {
        return;
    };
    match p.phase {
        PointerPhase::Leave => {
            if !ev.direct() {
                state.point_at(ev, None);
            }
            return;
        }
        PointerPhase::Up => {
            // A release carries the buttons it let go.
            if p.buttons.contains(PointerButtons::PRIMARY) && (!ev.direct() || ev.still()) {
                state.select(ev);
            }
            return;
        }
        PointerPhase::Move | PointerPhase::Enter | PointerPhase::Down => {}
    }
    if ev.direct() && p.phase != PointerPhase::Down {
        return;
    }
    let Some(r) = ev.rect_of(nodes.plot) else {
        return;
    };
    if r.w <= 0.0 || r.h <= 0.0 {
        return;
    }
    let (ux, uy) = plot_fraction(ev, r, p.x, p.y);
    let inside = if state.kind.is_cartesian() {
        (0.0..=1.0).contains(&ux)
    } else {
        (-0.05..=1.05).contains(&ux) && (-0.05..=1.05).contains(&uy)
    };
    let hover = if inside {
        let view = state.framing.borrow().view;
        hover_at(&state.model.borrow(), view, ux, uy, r.w, r.h)
    } else {
        None
    };
    state.point_at(ev, hover);
}

/// The readout's places in order: each station, each dot along `x`, or
/// each part.
fn stops(model: &Model) -> Vec<Hover> {
    if model.kind.is_parts() {
        model
            .parts
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                !matches!(model.kind, ChartKind::Pie | ChartKind::Donut) || p.end > p.start
            })
            .map(|(i, _)| Hover::Part(i))
            .collect()
    } else if model.kind.is_dotted() {
        let mut dots: Vec<(f32, Hover)> = model
            .scatter
            .iter()
            .enumerate()
            .flat_map(|(c, (_, dots))| {
                dots.iter()
                    .enumerate()
                    .map(move |(k, d)| (d.at.x, Hover::Dot(c, k)))
            })
            .collect();
        dots.sort_by(|a, b| a.0.total_cmp(&b.0));
        dots.into_iter().map(|d| d.1).collect()
    } else {
        (0..model.stations.len()).map(Hover::Station).collect()
    }
}

/// The zoom, pan and reset keys of a chart that pans and zooms; whether
/// `k` was one.
fn view_key(state: &State, ev: &mut EventCx<'_>, k: &viso_ui::KeyEvent) -> bool {
    let (x0, x1) = state.view.get();
    let at = state.hover_x().unwrap_or((x0 + x1) * 0.5);
    let plus = matches!(k.key, Key::Equal | Key::NumpadAdd) || k.logical == Some('+');
    match k.key {
        _ if plus => state.zoom_about(ev, 1.0 / ZOOM_STEP, at),
        Key::Minus | Key::NumpadSubtract => state.zoom_about(ev, ZOOM_STEP, at),
        Key::Digit0 | Key::Numpad0 => state.set_view(ev, 0.0, 1.0),
        Key::PageDown => state.pan_by(ev, (x1 - x0) * PAGE),
        Key::PageUp => state.pan_by(ev, -(x1 - x0) * PAGE),
        _ => return false,
    }
    ev.stop_propagation();
    true
}

fn key(state: &State, ev: &mut EventCx<'_>) {
    if let Some(change) = ev.focus_change() {
        if change == FocusChange::Lost {
            state.point_at(ev, None);
        }
        return;
    }
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
        return;
    };
    if state.zoomable && view_key(state, ev, &k) {
        return;
    }
    let stops = stops(&state.model.borrow());
    if stops.is_empty() {
        return;
    }
    let at = state
        .hover
        .get()
        .and_then(|h| stops.iter().position(|&s| s == h));
    let last = stops.len() - 1;
    // Left and Right follow the screen: read right to left, Left goes on.
    let on = |key: Key| {
        matches!(
            (key, ev.reads_rtl()),
            (Key::Right, false) | (Key::Left, true)
        )
    };
    let to = match k.key {
        Key::Left | Key::Right => Some(match at {
            None => {
                if on(k.key) {
                    0
                } else {
                    last
                }
            }
            Some(i) if on(k.key) => (i + 1).min(last),
            Some(i) => i.saturating_sub(1),
        }),
        Key::Home => Some(0),
        Key::End => Some(last),
        Key::Escape if at.is_some() => {
            state.point_at(ev, None);
            ev.stop_propagation();
            return;
        }
        Key::Enter | Key::Space if at.is_some() && !k.repeat => {
            state.select(ev);
            ev.stop_propagation();
            return;
        }
        _ => None,
    };
    if let Some(to) = to {
        state.point_at(ev, Some(stops[to]));
        state.follow(ev);
        ev.stop_propagation();
    }
}

/// Free `parent`'s children and build new ones with `build`.
fn rebuild(s: &mut StructureCx<'_>, parent: NodeId, build: impl FnOnce(&mut BuildCx<'_>)) {
    let kids: Vec<NodeId> = s.store.arena().children(parent).collect();
    let mut scratch = Vec::new();
    for kid in kids {
        s.store.free_tree(kid, s.effects, &mut scratch);
    }
    let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, parent);
    build(&mut cx);
}

/// Apply what the handlers asked since the last pass.
fn apply(state: &Rc<State>, s: &mut StructureCx<'_>) {
    let what = state.pending.replace(0);
    let Some(nodes) = state.nodes.get() else {
        return;
    };
    if what & pending::DATA != 0 {
        *state.model.borrow_mut() = state.work_out();
        let (x0, x1) = state.view.get();
        state.view.set(state.held(x0, x1));
        state.reframe();
        let mark = s.store.plot(nodes.plot).and_then(|p| p.mark.clone());
        s.store.set_plot(
            nodes.plot,
            viso_ui::Plot {
                mark,
                ..framed_plot(state)
            },
        );
        if let Some(legend) = nodes.legend {
            if what & pending::LEGEND != 0 {
                rebuild(s, legend, |cx| build_legend(state, cx));
            } else {
                let hidden = state.hidden.borrow();
                let items: Vec<NodeId> = s.store.arena().children(legend).collect();
                for (i, item) in items.into_iter().enumerate() {
                    let shown = !hidden.get(i).copied().unwrap_or(false);
                    s.store.set_opacity(item, if shown { 1.0 } else { 0.4 });
                    s.store
                        .set_semantic_state(item, SemanticState::checked(shown));
                }
            }
        }
    } else if what & pending::VIEW != 0 {
        state.reframe();
        let framing = state.framing.borrow();
        s.store.set_plot_view(
            nodes.plot,
            framing.view,
            framing.grid.clone(),
            framing.plot_guides(&state.style),
        );
    }
    if what & (pending::DATA | pending::VIEW) != 0 {
        if let Some(y_axis) = nodes.y_axis {
            rebuild(s, y_axis, |cx| build_y_labels(state, cx));
        }
        if let Some(x_axis) = nodes.x_axis {
            rebuild(s, x_axis, |cx| build_x_labels(state, cx));
        }
        s.store.set_semantics(nodes.root, state.semantics());
    }
    let relabel = state.kind == ChartKind::Donut && what & pending::HOVER != 0;
    if what & (pending::DATA | pending::VIEW) != 0 || relabel {
        rebuild(s, nodes.overlay, |cx| build_overlay(state, cx));
    }
    if what & (pending::HOVER | pending::DATA | pending::VIEW) != 0 {
        show_hover(state, s, nodes);
    }
    s.bindings.collect(s.store, s.states);
}

/// A row of the readout: its mark's color, the value shown, the series'
/// name, and what is said for it if not the value.
struct Row {
    color: Rgba,
    value: String,
    name: String,
    spoken: Option<String>,
}

/// The mark over the plot and the readout for what the pointer or the
/// keyboard points at.
fn show_hover(state: &Rc<State>, s: &mut StructureCx<'_>, nodes: Nodes) {
    let style = state.style;
    let model = state.model.borrow();
    let series = state.series.borrow();
    let view = state.framing.borrow().view;
    let Some(hover) = state.hover.get() else {
        s.store.set_plot_mark(nodes.plot, None);
        s.store.set_hidden(nodes.tooltip, true);
        return;
    };
    let value = &*state.value_format;
    let mut mark = PlotMark {
        radius: style.dot_radius,
        ring: style.surface,
        color: style.baseline,
        ..PlotMark::default()
    };
    let row = |color: Rgba, value: String, name: String| Row {
        color,
        value,
        name,
        spoken: None,
    };
    // The readout's title, its rows, and where it is (fractions of the
    // plot across, and up if it sits by a point).
    let (title, rows, at): (String, Vec<Row>, (f32, Option<f32>)) = match hover {
        Hover::Station(k) if model.kind == ChartKind::Radar => {
            mark.part = Some(k);
            mark.radius = style.dot_radius + 1.0;
            let mut rows = Vec::new();
            for column in &model.columns {
                if let Some(Some((v, _))) = column.at.get(k) {
                    let color = Model::color(&series, &style, column.series);
                    rows.push(row(color, value(*v), series[column.series].name.clone()));
                }
            }
            let n = model.stations.len().max(1) as f32;
            let turn = k as f32 / n;
            let x = 0.5 + 0.25 * (turn * TAU).sin();
            let y = 0.5 + 0.25 * (turn * TAU).cos();
            let title = model
                .station_labels
                .get(k, &*state.x_format)
                .unwrap_or_default();
            (title, rows, (x, Some(y)))
        }
        Hover::Station(k) => {
            let banded = model.categorical && model.kind != ChartKind::Line;
            if model.kind == ChartKind::Bar || (banded && model.kind.has_candles()) {
                mark.band = Some(model.band(k));
                mark.color = style.hover;
            } else {
                mark.line = model.stations.get(k).copied();
            }
            let mut rows = Vec::new();
            for column in &model.columns {
                let s = &series[column.series];
                let candle = s
                    .candles
                    .as_ref()
                    .filter(|_| model.kind.has_candles())
                    .and_then(|c| c.get(k))
                    .filter(|c| c.is_finite());
                if let Some(c) = candle {
                    let color = if c.rose() { style.up } else { style.down };
                    let (o, h, l, cl) =
                        (value(c.open), value(c.high), value(c.low), value(c.close));
                    rows.push(Row {
                        color,
                        value: format!("O {o}  H {h}  L {l}  C {cl}"),
                        name: s.name.clone(),
                        spoken: Some(format!("open {o}, high {h}, low {l}, close {cl}")),
                    });
                } else if let Some(Some((v, p))) = column.at.get(k) {
                    let color = Model::color(&series, &style, column.series);
                    if model.kind != ChartKind::Bar {
                        mark.dots.push((*p, color));
                    }
                    rows.push(row(color, value(*v), s.name.clone()));
                }
            }
            let x = model.stations.get(k).copied().unwrap_or(0.0);
            let title = model
                .station_labels
                .get(k, &*state.x_format)
                .unwrap_or_default();
            (title, rows, (view.across(x), None))
        }
        Hover::Dot(c, k) => {
            let Some((i, dots)) = model.scatter.get(c) else {
                return;
            };
            let Some(d) = dots.get(k) else {
                return;
            };
            let color = Model::color(&series, &style, *i);
            mark.dots.push((d.at, color));
            mark.radius = if model.kind == ChartKind::Bubble {
                d.radius
            } else {
                style.dot_radius + 1.5
            };
            let mut text = format!("{}, {}", (state.x_format)(d.x), value(d.y));
            let mut spoken = None;
            if let Some(size) = d.size {
                spoken = Some(format!("{text}, size {}", value(size)));
                text = format!("{text}  ·  {}", value(size));
            }
            (
                series[*i].name.clone(),
                vec![Row {
                    color,
                    value: text,
                    name: String::new(),
                    spoken,
                }],
                (view.across(d.at.x), Some(view.up(d.at.y))),
            )
        }
        Hover::Part(i) => {
            let Some(p) = model.parts.get(i) else {
                return;
            };
            mark.part = Some(p.shape);
            let color = Model::color(&series, &style, p.series);
            let share = format!("{:.0}%", p.share * 100.0);
            let shown = format!("{}  ·  {share}", value(p.value));
            let spoken = format!("{}, {share}", value(p.value));
            let at = match model.kind {
                ChartKind::Funnel => {
                    let n = model.parts.len().max(1) as f32;
                    (0.5, Some(1.0 - (i as f32 + 0.5) / n))
                }
                _ => {
                    let turn = (p.start + p.end) * 0.5;
                    let side = state.side;
                    let w = side + state.gutter;
                    let r = p.outer * (side / 2.0 - style.pull) / side;
                    let x = (state.gutter + side * (0.5 + r * (turn * TAU).sin())) / w;
                    (x, Some(0.5 + r * (turn * TAU).cos()))
                }
            };
            (
                series[p.series].name.clone(),
                vec![Row {
                    color,
                    value: shown,
                    name: String::new(),
                    spoken: Some(spoken),
                }],
                at,
            )
        }
    };
    s.store.set_plot_mark(nodes.plot, Some(mark));
    let spoken = rows
        .iter()
        .map(|r| {
            let v = r.spoken.as_ref().unwrap_or(&r.value);
            if r.name.is_empty() {
                v.clone()
            } else {
                format!("{} {v}", r.name)
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    s.store.set_semantics(
        nodes.tooltip,
        Semantics::role(Role::Status)
            .with_live(LiveRegion::Polite)
            .with_label(format!("{title}: {spoken}")),
    );
    let (x, y) = at;
    let x = x.clamp(0.0, 1.0);
    let near = |pct: f32| Some(Span { fixed: 12.0, pct });
    let (start, end) = if x <= 0.5 {
        (near(x), None)
    } else {
        (None, near(1.0 - x))
    };
    let (top, bottom) = match y.map(|y| y.clamp(0.0, 1.0)) {
        Some(y) if y > 0.5 => (near(1.0 - y), None),
        Some(y) => (None, near(y)),
        None => (Some(Span::dp(4.0)), None),
    };
    s.store.set_placement(
        nodes.tooltip,
        Placement::Absolute(AbsoluteInsets {
            top,
            end,
            bottom,
            start,
        }),
    );
    let kind = state.kind;
    drop(series);
    drop(model);
    rebuild(s, nodes.tooltip, |cx| {
        label(title)
            .font_size(style.font_size)
            .color(style.text_secondary)
            .build(cx);
        for r in rows {
            cx.flex(
                FlexStyle {
                    gap: 6.0,
                    align: Align::Center,
                    ..flex(Axis::Row, FIT)
                },
                |cx| {
                    let line = !(kind.is_dotted() || kind.is_parts());
                    key_mark(state, cx, r.color, line);
                    label(r.value)
                        .font_size(style.font_size)
                        .color(style.text)
                        .weight(FontWeight(600))
                        .build(cx);
                    if !r.name.is_empty() {
                        label(r.name)
                            .font_size(style.font_size)
                            .color(style.text_secondary)
                            .build(cx);
                    }
                },
            );
        }
    });
    s.store.set_hidden(nodes.tooltip, false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_about_a_round_figure_reads_clockwise_from_the_top() {
        let (t, r) = polar_at(0.5, 1.0, 100.0, 100.0, 0.0);
        assert!(t.abs() < 1e-6 && (r - 1.0).abs() < 1e-6, "{t} {r}");
        let (t, r) = polar_at(1.0, 0.5, 200.0, 100.0, 0.0);
        assert!((t - 0.25).abs() < 1e-6 && (r - 2.0).abs() < 1e-6, "{t} {r}");
        let (t, _) = polar_at(0.25, 0.5, 100.0, 100.0, 10.0);
        assert!((t - 0.75).abs() < 1e-6);
    }
}
