//! The [`StepSequencer`] — a grid of tracks by steps whose cells are
//! switched on and off: a drum pattern, a schedule, any on/off pattern over
//! time.
//!
//! A press on a cell switches it, and a drag carries on across the grid
//! setting every cell it passes to what the first became, the cells between
//! two samples of a quick drag included. With
//! [`velocity`](StepSequencer::velocity) on, each lit cell holds a velocity
//! drawn as how full it is: a press with Shift held on a lit cell sets it by
//! how high up the cell the pointer is, and dragging carries on setting it.
//! An application playing the pattern shows where it is with
//! [`SequencerHandle::set_playhead`], a column lit over the grid; moving it
//! moves one node and redraws nothing.
//!
//! The grid is one Tab stop holding a cursor cell: the arrows move it,
//! Home and End to its track's first and last step, Space or Enter switches
//! it, Delete switches it off, and with velocity on Page Up and Page Down
//! change its velocity by a tenth.
//!
//! Each switched cell fires [`on_change`](StepSequencer::on_change) with its
//! track, its step and its velocity, `0` for off.
//!
//! Semantics: a grid named by its label, telling its tracks and steps,
//! whose active descendant is the cursor cell: a grid cell named by its
//! track and step and checked when lit. The track names beside the grid are
//! left out, the cell naming its track.
//!
//! Invalidation: the cells draw as one batch of quads in one drawing,
//! redrawn when a cell or the cursor changes (`PAINT` of one node); the
//! playhead is a translated layer (`TRANSFORM`).
//!
//! ```
//! use viso_editors::step_sequencer;
//! use viso_ui::{BindingTable, BuildCx, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists};
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let drums = step_sequencer("Drums", ["Kick", "Snare", "Hat"], 16)
//!     .pattern([(0, 0), (0, 8), (1, 4), (1, 12)])
//!     .on_change(|_ev, track, step, velocity| {
//!         let _ = (track, step, velocity);
//!     })
//!     .build(&mut cx);
//! assert!(drums.is_on(&cx, 1, 4));
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_render::{Quad, QuadBatch};
use viso_ui::{
    Align, Axis, BuildCx, Component, Controls, EventCx, FlexStyle, Justify, Key, Length, Primitive,
    Rect, Rgba, Role, SemanticState, Semantics, Sizing, StateId, StateValue, StateWriter,
    StructureCx, TableFacts, Vec2,
};
use viso_widgets::label;

use crate::canvas::{
    Callback, Canvas, CanvasSpec, EditorColors, Gesture, Ink, callback, faded, gesture, raise,
};

/// What runs with each switched cell.
type OnChange = Callback<dyn FnMut(&mut EventCx<'_>, usize, usize, f32)>;

/// How a [`StepSequencer`] looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SequencerStyle {
    /// The side of a cell.
    pub cell: f32,
    /// The room between cells.
    pub gap: f32,
    /// How many steps make a beat, the beats shaded in turn (`0` shades
    /// none).
    pub beat: usize,
    /// The colours it draws with.
    pub colors: EditorColors,
    /// The size of the track names.
    pub font_size: f32,
    /// The colour of the track names.
    pub text: Rgba,
}

impl Default for SequencerStyle {
    fn default() -> Self {
        SequencerStyle {
            cell: 22.0,
            gap: 4.0,
            beat: 4,
            colors: EditorColors::default(),
            font_size: 13.0,
            text: viso_ui::ColorToken::Foreground.rgba(),
        }
    }
}

/// A grid of tracks by steps whose cells are switched on and off. Construct
/// one with [`step_sequencer`].
pub struct StepSequencer {
    label: String,
    tracks: Vec<String>,
    steps: usize,
    cells: Vec<f32>,
    velocity: bool,
    lit: f32,
    names: bool,
    style: SequencerStyle,
    on_change: OnChange,
    handle: Option<SequencerHandle>,
}

/// A step sequencer named `label` of `tracks`, named in order, by `steps`
/// steps, every cell off.
pub fn step_sequencer<S: Into<String>>(
    label: impl Into<String>,
    tracks: impl IntoIterator<Item = S>,
    steps: usize,
) -> StepSequencer {
    let tracks: Vec<String> = tracks.into_iter().map(Into::into).collect();
    let steps = steps.max(1);
    StepSequencer {
        label: label.into(),
        cells: vec![0.0; tracks.len() * steps],
        tracks,
        steps,
        velocity: false,
        lit: 1.0,
        names: true,
        style: SequencerStyle::default(),
        on_change: callback(),
        handle: None,
    }
}

impl StepSequencer {
    /// Light the cells `(track, step)` lists, at the velocity a cell lights
    /// at.
    pub fn pattern(mut self, cells: impl IntoIterator<Item = (usize, usize)>) -> Self {
        for (track, step) in cells {
            if track < self.tracks.len() && step < self.steps {
                self.cells[track * self.steps + step] = self.lit;
            }
        }
        self
    }

    /// Set cell `(track, step)` to `velocity`, `0` for off.
    pub fn cell(mut self, track: usize, step: usize, velocity: f32) -> Self {
        if track < self.tracks.len() && step < self.steps {
            self.cells[track * self.steps + step] = clamp01(velocity);
        }
        self
    }

    /// Give each lit cell a velocity, drawn and edited (default off).
    pub fn velocity(mut self, velocity: bool) -> Self {
        self.velocity = velocity;
        self
    }

    /// Light a switched cell at `velocity` (default one).
    pub fn lit_velocity(mut self, velocity: f32) -> Self {
        self.lit = clamp01(velocity).max(0.05);
        self
    }

    /// Show the tracks' names beside the grid (default on).
    pub fn track_names(mut self, names: bool) -> Self {
        self.names = names;
        self
    }

    /// Run `handler` with each switched cell's track, step and velocity, `0`
    /// for off.
    pub fn on_change(
        self,
        handler: impl FnMut(&mut EventCx<'_>, usize, usize, f32) + 'static,
    ) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`SequencerStyle`].
    pub fn style(mut self, style: SequencerStyle) -> Self {
        self.style = style;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the sequencer
    /// is built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: SequencerHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the sequencer into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> SequencerHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

/// Where a grid's cells lie.
#[derive(Debug, Clone, Copy)]
struct Lay {
    tracks: usize,
    steps: usize,
    /// A cell's width and height.
    cell: Vec2,
    gap: f32,
}

impl Lay {
    fn of(size: Vec2, tracks: usize, steps: usize, gap: f32) -> Lay {
        let fit = |extent: f32, n: usize| {
            ((extent - gap * (n.max(1) - 1) as f32) / n.max(1) as f32).max(1.0)
        };
        Lay {
            tracks,
            steps,
            cell: Vec2::new(fit(size.x, steps), fit(size.y, tracks)),
            gap,
        }
    }

    fn rect(&self, track: usize, step: usize) -> Rect {
        Rect::new(
            step as f32 * (self.cell.x + self.gap),
            track as f32 * (self.cell.y + self.gap),
            self.cell.x,
            self.cell.y,
        )
    }

    /// The cell at `at`, the room after a cell counted as its; `None` off
    /// the grid.
    fn at(&self, at: Vec2) -> Option<(usize, usize)> {
        let (px, py) = (self.cell.x + self.gap, self.cell.y + self.gap);
        if at.x < 0.0 || at.y < 0.0 {
            return None;
        }
        let (step, track) = ((at.x / px) as usize, (at.y / py) as usize);
        (track < self.tracks && step < self.steps).then_some((track, step))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    /// Setting each cell passed to lit or not, from the cell last set.
    Paint { lit: bool, from: (usize, usize) },
    /// Setting one cell's velocity.
    Velocity { track: usize, step: usize },
}

#[derive(Debug)]
struct Model {
    cells: Vec<f32>,
    cursor: (usize, usize),
    drag: Option<Drag>,
}

/// What a built sequencer's handlers and its handle share.
struct Parts {
    canvas: Canvas,
    model: RefCell<Model>,
    tracks: Vec<String>,
    steps: usize,
    velocity: bool,
    lit: f32,
    style: SequencerStyle,
    /// The step the playhead stands on, `-1` for none.
    playhead: StateId,
    /// The same step, for the handle to read.
    playhead_at: Cell<Option<usize>>,
    ink: RefCell<[Ink; 2]>,
    /// The cursor cell its semantics last named.
    named: RefCell<Option<(usize, usize)>>,
    on_change: OnChange,
}

impl Parts {
    fn lay(&self, w: &mut dyn StateWriter) -> Lay {
        let f = |w: &mut dyn StateWriter, id| match w.read(id) {
            Some(StateValue::Float(v)) => v,
            _ => 0.0,
        };
        let size = Vec2::new(f(w, self.canvas.width), f(w, self.canvas.height));
        Lay::of(size, self.tracks.len(), self.steps, self.style.gap)
    }

    /// Sets cell `(track, step)` to `velocity`, returning whether it changed.
    fn set(&self, m: &mut Model, track: usize, step: usize, velocity: f32) -> bool {
        let cell = &mut m.cells[track * self.steps + step];
        if *cell == velocity {
            return false;
        }
        *cell = velocity;
        true
    }

    fn report(&self, ev: &mut EventCx<'_>, changes: &[(usize, usize, f32)]) {
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            for &(track, step, velocity) in changes {
                f(ev, track, step, velocity);
            }
        }
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        let root = self.canvas.root.id();
        let Some((g, at, modifiers)) = gesture(ev, root) else {
            return;
        };
        let lay = self.lay(ev);
        // At most one cell per track and step changes in one sample; the
        // pointer's path is walked a cell at a time.
        let mut changes: Vec<(usize, usize, f32)> = Vec::new();
        {
            let mut m = self.model.borrow_mut();
            match g {
                Gesture::Press => {
                    let Some((track, step)) = lay.at(at) else {
                        return;
                    };
                    let v = m.cells[track * self.steps + step];
                    if self.velocity && modifiers.shift && v > 0.0 {
                        let v = velocity_at(&lay, track, step, at);
                        if self.set(&mut m, track, step, v) {
                            changes.push((track, step, v));
                        }
                        m.drag = Some(Drag::Velocity { track, step });
                    } else {
                        let lit = v <= 0.0;
                        let v = if lit { self.lit } else { 0.0 };
                        self.set(&mut m, track, step, v);
                        changes.push((track, step, v));
                        m.drag = Some(Drag::Paint {
                            lit,
                            from: (track, step),
                        });
                    }
                    m.cursor = (track, step);
                    ev.capture_pointer(root);
                    ev.request_focus(root);
                }
                Gesture::Drag => match m.drag {
                    Some(Drag::Paint { lit, from }) => {
                        let to = held(&lay, at);
                        let v = if lit { self.lit } else { 0.0 };
                        walk(from, to, |track, step| {
                            if self.set(&mut m, track, step, v) {
                                changes.push((track, step, v));
                            }
                        });
                        m.drag = Some(Drag::Paint { lit, from: to });
                    }
                    Some(Drag::Velocity { track, step }) => {
                        let v = velocity_at(&lay, track, step, at);
                        if self.set(&mut m, track, step, v) {
                            changes.push((track, step, v));
                        }
                    }
                    None => return,
                },
                Gesture::Release => {
                    if m.drag.take().is_none() {
                        return;
                    }
                    ev.release_pointer();
                }
            }
        }
        ev.stop_propagation();
        if !changes.is_empty() || g != Gesture::Drag {
            raise(ev, self.canvas.redraw);
        }
        self.report(ev, &changes);
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        if ev.focus_change().is_some() {
            raise(ev, self.canvas.redraw);
            return;
        }
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let (tracks, steps) = (self.tracks.len(), self.steps);
        let change = {
            let mut m = self.model.borrow_mut();
            if m.drag.is_some() || tracks == 0 {
                return;
            }
            let (t, s) = m.cursor;
            let v = m.cells[t * steps + s];
            let to = match k.key {
                Key::Left => Some((t, s.saturating_sub(1))),
                Key::Right => Some((t, (s + 1).min(steps - 1))),
                Key::Up => Some((t.saturating_sub(1), s)),
                Key::Down => Some(((t + 1).min(tracks - 1), s)),
                Key::Home => Some((t, 0)),
                Key::End => Some((t, steps - 1)),
                _ => None,
            };
            if let Some(to) = to {
                m.cursor = to;
                None
            } else {
                let next = match k.key {
                    Key::Space | Key::Enter => {
                        if v > 0.0 {
                            0.0
                        } else {
                            self.lit
                        }
                    }
                    Key::Delete | Key::Backspace => 0.0,
                    Key::PageUp if self.velocity && v > 0.0 => clamp01(v + 0.1),
                    Key::PageDown if self.velocity && v > 0.0 => clamp01(v - 0.1).max(0.05),
                    _ => return,
                };
                self.set(&mut m, t, s, next).then_some((t, s, next))
            }
        };
        ev.stop_propagation();
        raise(ev, self.canvas.redraw);
        if let Some(change) = change {
            self.report(ev, &[change]);
        }
    }

    fn draw(&self, s: &mut StructureCx<'_>, size: Vec2, resized: bool) {
        let colors = self.style.colors.resolved(s.store);
        let lay = Lay::of(size, self.tracks.len(), self.steps, self.style.gap);
        let mut ink = self.ink.borrow_mut();
        let [cells, head] = &mut *ink;
        if resized {
            let column = Rect::new(-2.0, -2.0, lay.cell.x + 4.0, size.y + 4.0);
            head.quad(
                column,
                faded(colors.accent, 0.22),
                5.0,
                (2.0, colors.accent),
            );
            head.show(s.store, self.canvas.layers[1], size);
        }
        let m = self.model.borrow();
        let radius = (lay.cell.x.min(lay.cell.y) * 0.18).round();
        let off = [faded(colors.grid, 0.45), faded(colors.grid, 0.25)];
        let none = viso_render::Border::NONE;
        let mut quads = Vec::with_capacity(m.cells.len() * 2);
        for track in 0..lay.tracks {
            for step in 0..lay.steps {
                let rect = lay.rect(track, step);
                let shade = step.checked_div(self.style.beat).map_or(0, |beat| beat % 2);
                let v = m.cells[track * self.steps + step];
                let lit = v > 0.0;
                if !lit || self.velocity {
                    quads.push(Quad {
                        rect,
                        color: off[shade],
                        radius,
                        border: none,
                    });
                }
                if lit {
                    let rect = if self.velocity {
                        let h = rect.h * v.max(0.15);
                        Rect::new(rect.x, rect.max_y() - h, rect.w, h)
                    } else {
                        rect
                    };
                    quads.push(Quad {
                        rect,
                        color: colors.ink,
                        radius,
                        border: none,
                    });
                }
            }
        }
        cells.push(Primitive::Quads(QuadBatch::new(quads)));
        let root = self.canvas.root.id();
        let (t, st) = m.cursor;
        if s.store.focused() == Some(root) && !self.tracks.is_empty() {
            let ring = lay.rect(t, st).inflate(2.0);
            cells.quad(ring, Rgba::TRANSPARENT, radius + 2.0, (2.0, colors.focus));
        }
        cells.show(s.store, self.canvas.layers[0], size);

        if self.tracks.is_empty() {
            return;
        }
        let rect = lay.rect(t, st);
        let centre = Vec2::new(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
        self.canvas.place_mark(s.store, 0, Some(centre));
        let mark = self.canvas.marks[0];
        let mut named = self.named.borrow_mut();
        if *named != Some(m.cursor) {
            *named = Some(m.cursor);
            let semantics = Semantics::role(Role::GridCell).with_label(format!(
                "{}, step {}",
                self.tracks[t],
                st + 1
            ));
            s.store.set_semantics(mark, semantics);
            s.store.set_table_facts(
                mark,
                TableFacts {
                    place: Some((t as u32, st as u32)),
                    ..TableFacts::default()
                },
            );
        }
        let v = m.cells[t * self.steps + st];
        s.store
            .set_semantic_state(mark, SemanticState::checked(v > 0.0));
    }
}

/// The cell nearest `at`, held to the grid.
fn held(lay: &Lay, at: Vec2) -> (usize, usize) {
    let (px, py) = (lay.cell.x + lay.gap, lay.cell.y + lay.gap);
    let pick = |v: f32, pitch: f32, n: usize| ((v / pitch).max(0.0) as usize).min(n - 1);
    (pick(at.y, py, lay.tracks), pick(at.x, px, lay.steps))
}

/// The velocity a pointer at `at` gives cell `(track, step)`: how high up
/// the cell it is.
fn velocity_at(lay: &Lay, track: usize, step: usize, at: Vec2) -> f32 {
    let rect = lay.rect(track, step);
    (1.0 - (at.y - rect.y) / rect.h).clamp(0.05, 1.0)
}

/// Visits each cell on the line from cell `from` to `to`, both included.
fn walk(from: (usize, usize), to: (usize, usize), mut visit: impl FnMut(usize, usize)) {
    let (dt, ds) = (to.0 as f32 - from.0 as f32, to.1 as f32 - from.1 as f32);
    let n = dt.abs().max(ds.abs()) as usize;
    for i in 0..=n {
        let f = if n == 0 { 0.0 } else { i as f32 / n as f32 };
        let t = (from.0 as f32 + dt * f).round() as usize;
        let s = (from.1 as f32 + ds * f).round() as usize;
        visit(t, s);
    }
}

impl Component for StepSequencer {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let st = self.style;
        let (tracks, steps) = (self.tracks.len(), self.steps);
        let pitch = st.cell + st.gap;
        let natural = Vec2::new(
            (pitch * steps as f32 - st.gap).max(st.cell),
            (pitch * tracks as f32 - st.gap).max(st.cell),
        );
        let playhead = cx.state(StateValue::Int(-1));
        let mut built = None;
        let row = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: 8.0,
                size: Sizing {
                    width: Length::Fit,
                    height: Length::Fit,
                },
                ..FlexStyle::default()
            },
            |cx| {
                if self.names && tracks > 0 {
                    let names = cx.flex(
                        FlexStyle {
                            axis: Axis::Column,
                            gap: st.gap,
                            size: Sizing {
                                width: Length::Fit,
                                height: Length::Fit,
                            },
                            ..FlexStyle::default()
                        },
                        |cx| {
                            for name in &self.tracks {
                                cx.flex(
                                    FlexStyle {
                                        axis: Axis::Row,
                                        align: Align::Center,
                                        justify: Justify::Start,
                                        size: Sizing {
                                            width: Length::Fit,
                                            height: Length::Fixed(st.cell),
                                        },
                                        ..FlexStyle::default()
                                    },
                                    |cx| {
                                        label(name.clone())
                                            .font_size(st.font_size)
                                            .color(st.text)
                                            .build(cx);
                                    },
                                );
                            }
                        },
                    );
                    cx.semantics(names, Semantics::role(Role::Group).with_hidden(true));
                }
                built = Some(Canvas::build(
                    cx,
                    CanvasSpec {
                        size: Sizing::fixed(natural.x, natural.y),
                        natural,
                        layers: 2,
                        marks: 1,
                        mark: Vec2::new(st.cell, st.cell),
                        focusable: false,
                    },
                ));
            },
        );
        let canvas = built.expect("built");
        let root = canvas.root;
        cx.focusable(root, true);
        cx.focus_ring(root, false);
        cx.semantics(
            root,
            Semantics::role(Role::Grid).with_label(self.label.clone()),
        );
        cx.table_facts(
            root,
            TableFacts {
                extent: Some((tracks as u32, steps as u32)),
                ..TableFacts::default()
            },
        );
        if let Some(&mark) = canvas.mark_handles.first() {
            cx.active_descendant(root.id(), mark);
        }
        let parts = Rc::new(Parts {
            canvas: canvas.clone(),
            model: RefCell::new(Model {
                cells: self.cells.clone(),
                cursor: (0, 0),
                drag: None,
            }),
            tracks: self.tracks.clone(),
            steps,
            velocity: self.velocity,
            lit: self.lit,
            style: st,
            playhead,
            playhead_at: Cell::new(None),
            ink: RefCell::new(Default::default()),
            named: RefCell::new(None),
            on_change: Rc::clone(&self.on_change),
        });
        let weak = Rc::downgrade(&parts);
        canvas.on_redraw(cx, move |s, size, resized| {
            if let Some(parts) = weak.upgrade() {
                parts.draw(s, size, resized);
            }
        });
        // The playhead moves its layer, nothing redrawn.
        let (head, w) = (canvas.layers[1], canvas.width);
        let (gap, count) = (st.gap, steps);
        cx.structure(move |s| {
            let place = move |s: &mut StructureCx<'_>| {
                let step = match s.states.get(playhead) {
                    Some(StateValue::Int(n)) if n >= 0 && (n as usize) < count => n as usize,
                    _ => {
                        s.store.set_hidden(head, true);
                        return;
                    }
                };
                let width = match s.states.get(w) {
                    Some(StateValue::Float(v)) => v,
                    _ => 0.0,
                };
                let cell = (width - gap * (count - 1) as f32) / count as f32;
                s.store.set_hidden(head, false);
                s.store
                    .set_translate(head, Vec2::new(step as f32 * (cell + gap), 0.0));
            };
            place(s);
            s.store
                .add_structure_hook(head, [playhead, w], move |s, _| place(s));
        });
        let p = Rc::clone(&parts);
        cx.on_pointer(root, move |ev| p.pointer(ev));
        let p = Rc::clone(&parts);
        cx.on_key(root, move |ev| p.key(ev));
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, row.id(), parts);
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application keeps to read a built step sequencer's
    /// pattern, set its cells and move its playhead.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the sequencer. Once
    /// it is gone, reads find nothing and writes do nothing. Writes do not
    /// fire `on_change`.
    pub struct SequencerHandle;
}

impl SequencerHandle {
    /// Cell `(track, step)`'s velocity, `0` for off or a cell it has not.
    pub fn velocity(self, cx: &impl Controls, track: usize, step: usize) -> f32 {
        cx.control::<Parts>(self.0)
            .and_then(|p| {
                (track < p.tracks.len() && step < p.steps)
                    .then(|| p.model.borrow().cells[track * p.steps + step])
            })
            .unwrap_or(0.0)
    }

    /// Whether cell `(track, step)` is lit.
    pub fn is_on(self, cx: &impl Controls, track: usize, step: usize) -> bool {
        self.velocity(cx, track, step) > 0.0
    }

    /// Every cell's velocity, a track's steps after the track before's.
    pub fn pattern(self, cx: &impl Controls) -> Vec<f32> {
        cx.control::<Parts>(self.0)
            .map(|p| p.model.borrow().cells.clone())
            .unwrap_or_default()
    }

    /// The cursor cell, as `(track, step)`.
    pub fn cursor(self, cx: &impl Controls) -> Option<(usize, usize)> {
        Some(cx.control::<Parts>(self.0)?.model.borrow().cursor)
    }

    /// Set cell `(track, step)` to `velocity`, `0` for off.
    pub fn set(self, w: &mut dyn StateWriter, track: usize, step: usize, velocity: f32) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        if track >= p.tracks.len() || step >= p.steps {
            return;
        }
        if p.set(&mut p.model.borrow_mut(), track, step, clamp01(velocity)) {
            raise(w, p.canvas.redraw);
        }
    }

    /// Switch every cell off.
    pub fn clear(self, w: &mut dyn StateWriter) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        p.model.borrow_mut().cells.fill(0.0);
        raise(w, p.canvas.redraw);
    }

    /// Light the column of `step`, or none: where a playing pattern is.
    pub fn set_playhead(self, w: &mut dyn StateWriter, step: Option<usize>) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        let step = step.filter(|&s| s < p.steps);
        p.playhead_at.set(step);
        w.set(p.playhead, StateValue::Int(step.map_or(-1, |s| s as i32)));
    }

    /// The step the playhead stands on, if it shows.
    pub fn playhead(self, cx: &impl Controls) -> Option<usize> {
        cx.control::<Parts>(self.0)?.playhead_at.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_lie_on_a_grid_with_their_gaps() {
        let lay = Lay::of(Vec2::new(4.0 * 26.0 - 4.0, 2.0 * 26.0 - 4.0), 2, 4, 4.0);
        assert_eq!(lay.cell, Vec2::new(22.0, 22.0));
        assert_eq!(lay.rect(1, 2), Rect::new(52.0, 26.0, 22.0, 22.0));
        assert_eq!(lay.at(Vec2::new(53.0, 27.0)), Some((1, 2)));
        assert_eq!(
            lay.at(Vec2::new(23.0, 3.0)),
            Some((0, 0)),
            "a gap is its cell's"
        );
        assert_eq!(lay.at(Vec2::new(500.0, 3.0)), None);
        assert_eq!(held(&lay, Vec2::new(500.0, -30.0)), (0, 3));
    }

    #[test]
    fn a_quick_drag_walks_every_cell_between() {
        let mut seen = Vec::new();
        walk((0, 0), (2, 5), |t, s| seen.push((t, s)));
        assert_eq!(seen.len(), 6);
        assert_eq!(seen[0], (0, 0));
        assert_eq!(seen[5], (2, 5));
        assert!(seen.windows(2).all(|w| w[1].1 == w[0].1 + 1));
    }
}
