//! A view's weather: its radar loop's clock, which weighs the radar's
//! frames among the image layers, and its wind particles, stepped each
//! frame and drawn as one mesh of trails in the view's points over the map
//! and under its labels.

use std::rc::Rc;
use std::sync::Arc;

use viso_render::{Mesh, MeshVertex, Primitive};
use viso_ui::{
    Align, BuildCx, Component, Drawing, FlexStyle, Length, NodeId, Sizing, StateValue, StructureCx,
    Vec2,
};

use super::rasters::Rasters;
use crate::camera::View;
use crate::weather::{Particles, Radar, RadarCells, Wind};

/// The longest step the particles take at once, in seconds: a frame that
/// came late does not fling them.
const MAX_STEP: f32 = 1.0 / 20.0;

/// The vertex buffers a wind layer cycles through, so that one the
/// renderer still holds is not written.
const RING: usize = 3;

/// A radar loop as it plays.
pub(crate) struct RadarPlay {
    pub radar: Radar,
    /// The series' time shown, seconds.
    pub time: f64,
    pub playing: bool,
    pub cells: Option<RadarCells>,
    /// What the cells held after the last write: an outside write differs.
    written: Option<(f32, bool)>,
}

/// Wind particles as they move.
pub(crate) struct WindPlay {
    pub wind: Wind,
    particles: Particles,
    node: Option<NodeId>,
    size: [f32; 2],
    ring: Vec<Arc<[MeshVertex]>>,
    turn: usize,
    indices: Option<Arc<[u32]>>,
    vertices: Vec<MeshVertex>,
    index_scratch: Vec<u32>,
    /// Seconds to step by at the next apply.
    pending: f32,
    started: bool,
    /// The view the trails were last laid for.
    laid: Option<View>,
}

/// A view's weather layers.
pub(crate) struct Weather {
    pub radar: Option<RadarPlay>,
    pub wind: Option<WindPlay>,
    parent: NodeId,
    /// A wind node to free at the next apply.
    retired: Option<NodeId>,
    weights: Vec<f32>,
    free_scratch: Vec<NodeId>,
    /// Bumped as the radar's weights change, for a test to read.
    pub revision: u64,
}

impl Weather {
    /// Weather drawn under `parent`, a node over the map.
    pub fn new(parent: NodeId) -> Self {
        Self {
            radar: None,
            wind: None,
            parent,
            retired: None,
            weights: Vec::new(),
            free_scratch: Vec::new(),
            revision: 0,
        }
    }

    /// Whether the frame clock must run for it.
    pub fn animating(&self, reduced_motion: bool) -> bool {
        let radar = self
            .radar
            .as_ref()
            .is_some_and(|r| r.playing && !r.radar.ended(r.time));
        radar || (self.wind.is_some() && !reduced_motion)
    }

    /// Advances it `dt` seconds; whether it changed.
    pub fn tick(&mut self, dt: f64, reduced_motion: bool) -> bool {
        let mut changed = false;
        if let Some(r) = &mut self.radar
            && r.playing
            && !r.radar.ended(r.time)
        {
            r.time = r.radar.advance(r.time, dt);
            changed = true;
        }
        if let Some(w) = &mut self.wind
            && !reduced_motion
        {
            w.pending += dt as f32;
            changed = true;
        }
        changed
    }

    /// Plays `radar` (or none), its frames drawn by `rasters`, its playback
    /// written into `cells`.
    pub fn set_radar(
        &mut self,
        radar: Option<Radar>,
        cells: Option<RadarCells>,
        playing: bool,
        rasters: &mut Rasters,
    ) {
        match radar {
            Some(radar) => {
                let frames = radar.frames.iter().map(|(_, s)| s.clone()).collect();
                rasters.set_frames(frames, radar.opacity);
                let time = radar.span().map_or(0.0, |s| s.0);
                let cells = cells.or_else(|| self.radar.as_ref().and_then(|r| r.cells));
                self.radar = Some(RadarPlay {
                    radar,
                    time,
                    playing,
                    cells,
                    written: None,
                });
            }
            None => {
                rasters.set_frames(Vec::new(), 1.0);
                self.radar = None;
            }
        }
    }

    /// Moves wind `wind` (or none) over the map.
    pub fn set_wind(&mut self, wind: Option<Wind>) {
        if let Some(old) = self.wind.take() {
            self.retired = old.node.or(self.retired);
        }
        self.wind = wind.map(|wind| WindPlay {
            particles: Particles::new(&wind),
            wind,
            node: None,
            size: [0.0, 0.0],
            ring: Vec::new(),
            turn: 0,
            indices: None,
            vertices: Vec::new(),
            index_scratch: Vec::new(),
            pending: 0.0,
            started: false,
            laid: None,
        });
    }

    /// The radar's time since its first frame, whether it plays, and the
    /// span of its frames, in seconds.
    pub fn radar_time(&self) -> Option<(f64, bool, f64)> {
        let r = self.radar.as_ref()?;
        let (first, last) = r.radar.span()?;
        Some((r.time - first, r.playing, last - first))
    }

    /// Writes the weather into the tree for `view`.
    pub fn apply(&mut self, s: &mut StructureCx<'_>, view: &View, rasters: &mut Rasters) {
        if let Some(node) = self.retired.take() {
            s.store.free_tree(node, s.effects, &mut self.free_scratch);
        }
        if let Some(r) = &mut self.radar {
            let first = r.radar.span().map_or(0.0, |s| s.0);
            if let Some(cells) = r.cells {
                let time = match s.states.get(cells.time) {
                    Some(StateValue::Float(v)) => Some(v),
                    _ => None,
                };
                let playing = match s.states.get(cells.playing) {
                    Some(StateValue::Bool(b)) => Some(b),
                    _ => None,
                };
                // At first the cells say where to start; after, a value
                // other than the one written was written from outside.
                let (seek, play) = match r.written {
                    None => (time, playing),
                    Some(w) => (time.filter(|&t| t != w.0), playing.filter(|&p| p != w.1)),
                };
                if let Some(t) = seek.filter(|t| t.is_finite()) {
                    r.time = first + f64::from(t);
                }
                if let Some(p) = play {
                    r.playing = p;
                }
                let now = ((r.time - first) as f32, r.playing);
                if r.written != Some(now) {
                    s.states.set(cells.time, StateValue::Float(now.0));
                    s.states.set(cells.playing, StateValue::Bool(now.1));
                    r.written = Some(now);
                }
            }
            let before = self.weights.clone();
            r.radar.weights(r.time, &mut self.weights);
            if before != self.weights {
                self.revision += 1;
            }
            rasters.set_weights(&self.weights);
        }
        if let Some(w) = &mut self.wind {
            let size = [view.size[0] as f32, view.size[1] as f32];
            if w.size != size
                && let Some(old) = w.node.take()
            {
                s.store.free_tree(old, s.effects, &mut self.free_scratch);
            }
            let stepped = !w.started || w.pending > 0.0;
            if stepped {
                let dt = if w.started {
                    w.pending.min(MAX_STEP)
                } else {
                    0.0
                };
                w.pending = 0.0;
                w.started = true;
                w.particles.step(&w.wind, view, dt);
            }
            // Nothing moved: the trails stand as laid.
            if !stepped && w.node.is_some() && w.laid.as_ref() == Some(view) {
                return;
            }
            w.laid = Some(*view);
            w.particles
                .trails(&w.wind, view, &mut w.vertices, &mut w.index_scratch);
            if w.indices
                .as_ref()
                .is_none_or(|i| i.len() != w.index_scratch.len())
            {
                w.indices = Some(Arc::from(w.index_scratch.as_slice()));
            }
            // A buffer the renderer has let go of is written again; the
            // ring grows only while it holds every one.
            let n = w.vertices.len();
            w.turn = (w.turn + 1) % RING;
            let reused = w.ring.get_mut(w.turn).and_then(|slot| {
                let buf = Arc::get_mut(slot).filter(|b| b.len() == n)?;
                buf.copy_from_slice(&w.vertices);
                Some(Arc::clone(slot))
            });
            let vertices = match reused {
                Some(v) => v,
                None => {
                    let v: Arc<[MeshVertex]> = Arc::from(w.vertices.as_slice());
                    if w.ring.len() < RING {
                        w.ring.push(Arc::clone(&v));
                    } else {
                        w.ring[w.turn] = Arc::clone(&v);
                    }
                    v
                }
            };
            let indices = Arc::clone(w.indices.as_ref().expect("indices"));
            let drawing = Drawing::new(
                vec![Primitive::Mesh(Mesh::new(vertices, indices))],
                Vec2::new(size[0], size[1]),
            );
            match w.node {
                Some(node) => s.store.set_drawing(node, drawing),
                None => {
                    let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, self.parent);
                    w.node = Some(cx.drawing(Sizing::fixed(size[0], size[1]), drawing).id());
                    w.size = size;
                }
            }
        }
    }
}

/// A radar loop's timeline: a button that plays and pauses it and a
/// slider through its frames' times, bound to the cells a map view plays
/// its radar into ([`MapView::radar_cells`](crate::MapView::radar_cells)).
pub struct RadarTimeline {
    cells: RadarCells,
    span: f64,
    label: String,
}

/// The timeline of `radar`, played through `cells`.
pub fn radar_timeline(cells: RadarCells, radar: &Radar) -> RadarTimeline {
    RadarTimeline {
        cells,
        span: radar.span().map_or(0.0, |(a, b)| b - a),
        label: "Radar time".to_owned(),
    }
}

impl RadarTimeline {
    /// The slider's name for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
}

/// The width of the parent, the height of the content.
fn wide() -> Sizing {
    Sizing {
        width: Length::Fill { weight: 1.0 },
        height: Length::Fit,
    }
}

impl Component for RadarTimeline {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let cells = self.cells;
        let span = self.span.max(1e-3) as f32;
        let label = self.label.clone();
        let toggle = Rc::new(move |ev: &mut viso_ui::EventCx<'_>| {
            let playing = matches!(ev.get(cells.playing), Some(StateValue::Bool(true)));
            ev.set(cells.playing, StateValue::Bool(!playing));
        });
        cx.flex(
            FlexStyle {
                gap: 8.0,
                align: Align::Center,
                size: wide(),
                ..FlexStyle::default()
            },
            |cx| {
                let toggle = Rc::clone(&toggle);
                viso_widgets::button("Play or pause")
                    .on_click(move |ev| toggle(ev))
                    .build(cx);
                viso_widgets::slider(label)
                    .range(0.0, span)
                    .bind(cells.time)
                    .size(wide())
                    .build(cx);
            },
        );
    }
}
