//! The [`EaseEditor`] — a cubic-Bézier easing edited by dragging its two
//! control points, as CSS's `cubic-bezier(x1, y1, x2, y2)` is.
//!
//! The editor draws time across and progress up: the unit square with its
//! grid, the straight linear easing, the curve from `(0, 0)` to `(1, 1)` and
//! the arms from each end to its control point. A control point's time is
//! held to `[0, 1]`; its progress may go [`margin`](EaseEditor::margin)
//! past either edge of the square, room the editor leaves above and below
//! it, so an easing can overshoot. A press on a control point picks it up
//! and a drag carries it with the pointer. Under the square a
//! [`preview`](EaseEditor::preview) strip shows where the eased value
//! stands at even steps of time. [`presets`](EaseEditor::presets) adds a row
//! of buttons setting the named easings.
//!
//! The two control points are Tab stops; the arrows move the focused one a
//! hundredth (a tenth with Shift). Each change fires
//! [`on_change`](EaseEditor::on_change) with the curve.
//!
//! Semantics: a group named by its label holding a slider for each control
//! point, its value the point's progress and its time and progress as text,
//! and the preset buttons.
//!
//! Invalidation: a change redraws the editor's live drawing (`PAINT` of one
//! node) and moves the two marks (`TRANSFORM`); the grid redraws only on a
//! resize.
//!
//! ```
//! use viso_editors::{EasePreset, ease_editor};
//! use viso_math::CubicBezier;
//! use viso_ui::{BindingTable, BuildCx, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists};
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let ease = ease_editor("Entrance")
//!     .value(EasePreset::EaseOut.bezier())
//!     .presets(EasePreset::ALL)
//!     .on_change(|_ev, curve: CubicBezier| {
//!         let _ = curve.at(0.5);
//!     })
//!     .build(&mut cx);
//! assert_eq!(ease.value(&cx), Some(EasePreset::EaseOut.bezier()));
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_math::{CubicBezier, Easing};
use viso_ui::{
    Axis, BuildCx, Component, Controls, EventCx, FlexStyle, FocusChange, Key, Length, Rect, Rgba,
    Role, SemanticState, Semantics, Sizing, StateWriter, StructureCx, Vec2,
};
use viso_widgets::button;

use crate::canvas::{
    Callback, Canvas, CanvasSpec, EditorColors, Gesture, Ink, callback, cubic_to, faded, gesture,
    move_to, nudge, raise,
};

/// What runs with the curve at each change.
type OnChange = Callback<dyn FnMut(&mut EventCx<'_>, CubicBezier)>;

/// A named easing a preset button sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EasePreset {
    /// CSS `ease`: `cubic-bezier(0.25, 0.1, 0.25, 1)`.
    Ease,
    /// CSS `ease-in`: `cubic-bezier(0.42, 0, 1, 1)`.
    EaseIn,
    /// CSS `ease-out`: `cubic-bezier(0, 0, 0.58, 1)`.
    EaseOut,
    /// CSS `ease-in-out`: `cubic-bezier(0.42, 0, 0.58, 1)`.
    EaseInOut,
    /// CSS `linear`: `cubic-bezier(0, 0, 1, 1)`.
    Linear,
}

impl EasePreset {
    /// Every preset, in the order a row of them shows.
    pub const ALL: [EasePreset; 5] = [
        EasePreset::Ease,
        EasePreset::EaseIn,
        EasePreset::EaseOut,
        EasePreset::EaseInOut,
        EasePreset::Linear,
    ];

    /// Its curve.
    pub fn bezier(self) -> CubicBezier {
        match self {
            EasePreset::Ease => CubicBezier::new(0.25, 0.1, 0.25, 1.0),
            EasePreset::EaseIn => CubicBezier::new(0.42, 0.0, 1.0, 1.0),
            EasePreset::EaseOut => CubicBezier::new(0.0, 0.0, 0.58, 1.0),
            EasePreset::EaseInOut => CubicBezier::new(0.42, 0.0, 0.58, 1.0),
            EasePreset::Linear => CubicBezier::new(0.0, 0.0, 1.0, 1.0),
        }
    }

    /// Its name, as its button shows it.
    pub fn name(self) -> &'static str {
        match self {
            EasePreset::Ease => "Ease",
            EasePreset::EaseIn => "Ease in",
            EasePreset::EaseOut => "Ease out",
            EasePreset::EaseInOut => "Ease in-out",
            EasePreset::Linear => "Linear",
        }
    }
}

/// How an [`EaseEditor`] looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EaseEditorStyle {
    /// The size of its curve within its parent; a `Fit` axis takes 220
    /// across and 280 down.
    pub size: Sizing,
    /// The colours it draws with.
    pub colors: EditorColors,
}

impl Default for EaseEditorStyle {
    fn default() -> Self {
        EaseEditorStyle {
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
            colors: EditorColors::default(),
        }
    }
}

/// A cubic-Bézier easing edited by dragging its control points. Construct
/// one with [`ease_editor`].
pub struct EaseEditor {
    label: String,
    point_labels: [String; 2],
    value: CubicBezier,
    margin: f32,
    preview: bool,
    presets: Vec<EasePreset>,
    presets_label: String,
    style: EaseEditorStyle,
    on_change: OnChange,
    handle: Option<EaseEditorHandle>,
}

/// An ease editor named `label`, at CSS `ease`, its progress free a
/// quarter past the square, with a preview strip and no presets.
pub fn ease_editor(label: impl Into<String>) -> EaseEditor {
    EaseEditor {
        label: label.into(),
        point_labels: ["Control point 1".to_owned(), "Control point 2".to_owned()],
        value: EasePreset::Ease.bezier(),
        margin: 0.25,
        preview: true,
        presets: Vec::new(),
        presets_label: "Presets".to_owned(),
        style: EaseEditorStyle::default(),
        on_change: callback(),
        handle: None,
    }
}

impl EaseEditor {
    /// Start at `curve`.
    pub fn value(mut self, curve: CubicBezier) -> Self {
        self.value = curve;
        self
    }

    /// Let a control point's progress go `margin` past either edge of the
    /// square (default a quarter).
    pub fn margin(mut self, margin: f32) -> Self {
        self.margin = if margin.is_finite() {
            margin.max(0.0)
        } else {
            0.0
        };
        self
    }

    /// Show the preview strip under the square (default on).
    pub fn preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }

    /// Show a button for each of `presets` under the editor.
    pub fn presets(mut self, presets: impl IntoIterator<Item = EasePreset>) -> Self {
        self.presets = presets.into_iter().collect();
        self
    }

    /// Name the row of presets for assistive technology (default
    /// "Presets").
    pub fn presets_label(mut self, label: impl Into<String>) -> Self {
        self.presets_label = label.into();
        self
    }

    /// Name the two control points for assistive technology (default
    /// "Control point 1" and "Control point 2").
    pub fn point_labels(mut self, first: impl Into<String>, second: impl Into<String>) -> Self {
        self.point_labels = [first.into(), second.into()];
        self
    }

    /// Run `handler` with the curve at each change.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, CubicBezier) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`EaseEditorStyle`].
    pub fn style(mut self, style: EaseEditorStyle) -> Self {
        self.style = style;
        self
    }

    /// Set the size of its curve within its parent.
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the editor is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: EaseEditorHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the editor into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> EaseEditorHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// The room round the plot.
const PAD: f32 = 12.0;
/// The height of the preview strip.
const STRIP: f32 = 22.0;
/// A control point's radius.
const R: f32 = 6.0;
/// How near a control point a press picks it up.
const HIT: f32 = 12.0;
/// How many steps of time the preview strip marks.
const STEPS: usize = 10;

/// Where an editor's parts lie: the unit square, and the strip under it.
#[derive(Debug, Clone, Copy)]
struct Lay {
    unit: Rect,
    strip: Option<Rect>,
    margin: f32,
}

impl Lay {
    fn of(size: Vec2, margin: f32, preview: bool) -> Lay {
        let strip_h = if preview { STRIP } else { 0.0 };
        let w = (size.x - 2.0 * PAD).max(1.0);
        let room = (size.y - 2.0 * PAD - strip_h).max(1.0);
        let h = room / (1.0 + 2.0 * margin);
        let unit = Rect::new(PAD, PAD + h * margin, w, h);
        let strip = preview.then(|| Rect::new(PAD, size.y - PAD - strip_h + 6.0, w, strip_h - 6.0));
        Lay {
            unit,
            strip,
            margin,
        }
    }

    fn screen(&self, x: f32, y: f32) -> Vec2 {
        Vec2::new(
            self.unit.x + self.unit.w * x,
            self.unit.max_y() - self.unit.h * y,
        )
    }

    /// The curve point at `at`, held to the room it may take.
    fn point(&self, at: Vec2) -> (f32, f32) {
        let x = (at.x - self.unit.x) / self.unit.w;
        let y = (self.unit.max_y() - at.y) / self.unit.h;
        self.held(x, y)
    }

    fn held(&self, x: f32, y: f32) -> (f32, f32) {
        let x = if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) };
        let y = if y.is_nan() {
            0.0
        } else {
            y.clamp(-self.margin, 1.0 + self.margin)
        };
        (x, y)
    }
}

/// Control point `i` of `c`.
fn control(c: &CubicBezier, i: usize) -> (f32, f32) {
    if i == 0 { (c.x1, c.y1) } else { (c.x2, c.y2) }
}

fn set_control(c: &mut CubicBezier, i: usize, (x, y): (f32, f32)) {
    if i == 0 {
        (c.x1, c.y1) = (x, y);
    } else {
        (c.x2, c.y2) = (x, y);
    }
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    index: usize,
    grab: Vec2,
}

#[derive(Debug)]
struct Model {
    curve: CubicBezier,
    selected: Option<usize>,
    drag: Option<Drag>,
    focus_to: Option<(usize, bool)>,
}

/// What a built editor's handlers and its handle share.
struct Parts {
    canvas: Canvas,
    model: RefCell<Model>,
    margin: f32,
    preview: bool,
    style: EaseEditorStyle,
    labels: [String; 2],
    ink: RefCell<[Ink; 2]>,
    /// What each mark's semantics last said, in hundredths.
    named: RefCell<[Option<(i32, i32)>; 2]>,
    on_change: OnChange,
}

impl Parts {
    fn lay(&self, w: &mut dyn StateWriter) -> Lay {
        let f = |w: &mut dyn StateWriter, id| match w.read(id) {
            Some(viso_ui::StateValue::Float(v)) => v,
            _ => 0.0,
        };
        let size = Vec2::new(f(w, self.canvas.width), f(w, self.canvas.height));
        Lay::of(size, self.margin, self.preview)
    }

    fn report(&self, ev: &mut EventCx<'_>) {
        let curve = self.model.borrow().curve;
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, curve);
        }
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        let root = self.canvas.root.id();
        let Some((g, at, _)) = gesture(ev, root) else {
            return;
        };
        let lay = self.lay(ev);
        let changed = match g {
            Gesture::Press => {
                let mut m = self.model.borrow_mut();
                let near = (0..2)
                    .map(|i| {
                        let (x, y) = control(&m.curve, i);
                        (i, lay.screen(x, y))
                    })
                    .map(|(i, p)| (i, p, p.distance(at)))
                    .filter(|&(_, _, d)| d <= HIT)
                    .min_by(|a, b| a.2.total_cmp(&b.2));
                let Some((index, p, _)) = near else {
                    return;
                };
                m.drag = Some(Drag {
                    index,
                    grab: at - p,
                });
                m.selected = Some(index);
                m.focus_to = Some((index, false));
                ev.capture_pointer(root);
                false
            }
            Gesture::Drag => {
                let mut m = self.model.borrow_mut();
                let Some(d) = m.drag else {
                    return;
                };
                let to = lay.point(at - d.grab);
                if control(&m.curve, d.index) == to {
                    false
                } else {
                    set_control(&mut m.curve, d.index, to);
                    true
                }
            }
            Gesture::Release => {
                if self.model.borrow_mut().drag.take().is_none() {
                    return;
                }
                ev.release_pointer();
                false
            }
        };
        ev.stop_propagation();
        raise(ev, self.canvas.redraw);
        if changed {
            self.report(ev);
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let Some(i) = ev.focused().and_then(|n| self.canvas.mark_of(n)) else {
            return;
        };
        let step = nudge(k.modifiers);
        let (dx, dy) = match k.key {
            Key::Left => (-step, 0.0),
            Key::Right => (step, 0.0),
            Key::Up => (0.0, step),
            Key::Down => (0.0, -step),
            _ => return,
        };
        ev.stop_propagation();
        let lay = self.lay(ev);
        {
            let mut m = self.model.borrow_mut();
            if m.drag.is_some() {
                return;
            }
            let (x, y) = control(&m.curve, i);
            let to = lay.held(x + dx, y + dy);
            if to == (x, y) {
                return;
            }
            set_control(&mut m.curve, i, to);
        }
        raise(ev, self.canvas.redraw);
        self.report(ev);
    }

    fn focus(&self, ev: &mut EventCx<'_>, i: usize, change: FocusChange) {
        if change == FocusChange::Gained {
            let mut m = self.model.borrow_mut();
            if m.drag.is_none() {
                m.selected = Some(i);
            }
        }
        raise(ev, self.canvas.redraw);
    }

    /// Sets `curve` and tells `on_change`.
    fn choose(&self, ev: &mut EventCx<'_>, curve: CubicBezier) {
        {
            let mut m = self.model.borrow_mut();
            if m.curve == curve {
                return;
            }
            m.curve = curve;
            m.drag = None;
        }
        raise(ev, self.canvas.redraw);
        self.report(ev);
    }

    fn draw(&self, s: &mut StructureCx<'_>, size: Vec2, resized: bool) {
        let colors = self.style.colors.resolved(s.store);
        let lay = Lay::of(size, self.margin, self.preview);
        let mut ink = self.ink.borrow_mut();
        let [still, live] = &mut *ink;
        if resized {
            let panel = Rect::new(2.0, 2.0, (size.x - 4.0).max(0.0), (size.y - 4.0).max(0.0));
            still.quad(panel, colors.surface, 6.0, (0.0, Rgba::TRANSPARENT));
            let line = faded(colors.grid, 0.5);
            let u = lay.unit;
            for i in 1..4 {
                let f = i as f32 * 0.25;
                let x = (u.x + u.w * f).round();
                let y = (u.y + u.h * f).round();
                still.quad(
                    Rect::new(x - 0.5, u.y, 1.0, u.h),
                    line,
                    0.0,
                    (0.0, Rgba::TRANSPARENT),
                );
                still.quad(
                    Rect::new(u.x, y - 0.5, u.w, 1.0),
                    line,
                    0.0,
                    (0.0, Rgba::TRANSPARENT),
                );
            }
            still.quad(u, Rgba::TRANSPARENT, 0.0, (1.0, colors.grid));
            still.line(
                lay.screen(0.0, 0.0),
                lay.screen(1.0, 1.0),
                1.0,
                faded(colors.grid, 0.6),
            );
            if let Some(strip) = lay.strip {
                let mid = strip.y + strip.h * 0.5;
                still.quad(
                    Rect::new(strip.x, mid - 1.0, strip.w, 2.0),
                    faded(colors.grid, 0.5),
                    1.0,
                    (0.0, Rgba::TRANSPARENT),
                );
            }
            still.show(s.store, self.canvas.layers[0], size);
        }
        let mut m = self.model.borrow_mut();
        let focused = s.store.focused().and_then(|n| self.canvas.mark_of(n));
        let c = m.curve;
        let (p0, p3) = (lay.screen(0.0, 0.0), lay.screen(1.0, 1.0));
        let (p1, p2) = (lay.screen(c.x1, c.y1), lay.screen(c.x2, c.y2));
        let arm = faded(colors.ink, 0.6);
        live.line(p0, p1, 1.5, arm);
        live.line(p3, p2, 1.5, arm);
        live.stroke(vec![move_to(p0), cubic_to(p1, p2, p3)], 2.5, colors.ink);
        live.disc(p0, 3.0, colors.ink, (0.0, Rgba::TRANSPARENT));
        live.disc(p3, 3.0, colors.ink, (0.0, Rgba::TRANSPARENT));
        for (i, p) in [p1, p2].into_iter().enumerate() {
            if m.selected == Some(i) {
                let ring = if focused == Some(i) {
                    colors.focus
                } else {
                    colors.accent
                };
                live.ring(p, R + 4.0, 2.0, ring);
            }
            live.disc(p, R, colors.handle, (2.0, colors.ink));
        }
        if let Some(strip) = lay.strip {
            let mid = strip.y + strip.h * 0.5;
            let easing = Easing::CubicBezier(c);
            for i in 0..=STEPS {
                let t = i as f32 / STEPS as f32;
                let v = easing.apply(t);
                let x = strip.x + strip.w * v.clamp(-self.margin, 1.0 + self.margin);
                let r = if i == 0 || i == STEPS { 3.5 } else { 2.5 };
                live.disc(
                    Vec2::new(x, mid),
                    r,
                    faded(colors.ink, 0.4 + 0.6 * t),
                    (0.0, Rgba::TRANSPARENT),
                );
            }
        }
        live.show(s.store, self.canvas.layers[1], size);

        let mut named = self.named.borrow_mut();
        for (i, p) in [p1, p2].into_iter().enumerate() {
            let mark = self.canvas.marks[i];
            self.canvas.place_mark(s.store, i, Some(p));
            let (x, y) = control(&c, i);
            let key = ((x * 100.0).round() as i32, (y * 100.0).round() as i32);
            if named[i] != Some(key) {
                named[i] = Some(key);
                let semantics = Semantics::role(Role::Slider)
                    .with_label(self.labels[i].clone())
                    .with_value(format!("{:.2}, {:.2}", x, y));
                s.store.set_semantics(mark, semantics);
            }
            let state = SemanticState::slider(y, -self.margin, 1.0 + self.margin);
            s.store.set_semantic_state(mark, state);
        }
        if let Some((i, keyboard)) = m.focus_to.take() {
            let mark = self.canvas.marks[i];
            if keyboard {
                viso_ui::focus_node(s.store, mark);
            } else {
                viso_ui::focus_quietly(s.store, mark);
            }
        }
    }
}

impl Component for EaseEditor {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let value = CubicBezier::new(
            self.value.x1,
            self.value.y1.clamp(-self.margin, 1.0 + self.margin),
            self.value.x2,
            self.value.y2.clamp(-self.margin, 1.0 + self.margin),
        );
        let mut built = None;
        let column = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                gap: 8.0,
                size: Sizing {
                    width: Length::Fit,
                    height: Length::Fit,
                },
                ..FlexStyle::default()
            },
            |cx| {
                let canvas = Canvas::build(
                    cx,
                    CanvasSpec {
                        size: self.style.size,
                        natural: Vec2::new(220.0, 280.0),
                        layers: 2,
                        marks: 2,
                        mark: Vec2::new(2.0 * R + 8.0, 2.0 * R + 8.0),
                        focusable: true,
                    },
                );
                let parts = Rc::new(Parts {
                    canvas: canvas.clone(),
                    model: RefCell::new(Model {
                        curve: value,
                        selected: None,
                        drag: None,
                        focus_to: None,
                    }),
                    margin: self.margin,
                    preview: self.preview,
                    style: self.style,
                    labels: self.point_labels.clone(),
                    ink: RefCell::new(Default::default()),
                    named: RefCell::new([None; 2]),
                    on_change: Rc::clone(&self.on_change),
                });
                if !self.presets.is_empty() {
                    let row = cx.flex(
                        FlexStyle {
                            axis: Axis::Row,
                            gap: 6.0,
                            size: Sizing {
                                width: Length::Fit,
                                height: Length::Fit,
                            },
                            ..FlexStyle::default()
                        },
                        |cx| {
                            for &preset in &self.presets {
                                let p = Rc::clone(&parts);
                                button(preset.name())
                                    .on_click(move |ev| p.choose(ev, preset.bezier()))
                                    .build(cx);
                            }
                        },
                    );
                    cx.semantics(
                        row,
                        Semantics::role(Role::Group).with_label(self.presets_label.clone()),
                    );
                }
                built = Some((canvas, parts));
            },
        );
        let (canvas, parts) = built.expect("built");
        cx.semantics(
            column,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );
        cx.semantics(canvas.root, Semantics::role(Role::Group));
        let weak = Rc::downgrade(&parts);
        canvas.on_redraw(cx, move |s, size, resized| {
            if let Some(parts) = weak.upgrade() {
                parts.draw(s, size, resized);
            }
        });
        let p = Rc::clone(&parts);
        cx.on_pointer(canvas.root, move |ev| p.pointer(ev));
        let p = Rc::clone(&parts);
        cx.on_key(canvas.root, move |ev| p.key(ev));
        for (i, &mark) in canvas.mark_handles.iter().enumerate() {
            let p = Rc::clone(&parts);
            cx.on_key(mark, move |ev| {
                if let Some(change) = ev.focus_change() {
                    p.focus(ev, i, change);
                }
            });
        }
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, column.id(), parts);
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application keeps to read a built ease editor's curve
    /// and set it.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the editor. Once the
    /// editor is gone, reads find nothing and writes do nothing. Writes do
    /// not fire `on_change`.
    pub struct EaseEditorHandle;
}

impl EaseEditorHandle {
    /// The curve, if the editor lives.
    pub fn value(self, cx: &impl Controls) -> Option<CubicBezier> {
        Some(cx.control::<Parts>(self.0)?.model.borrow().curve)
    }

    /// The curve as an [`Easing`], if the editor lives.
    pub fn easing(self, cx: &impl Controls) -> Option<Easing> {
        self.value(cx).map(Easing::CubicBezier)
    }

    /// Show `curve`, its progress held to the editor's margin; a drag under
    /// way is dropped.
    pub fn set_value(self, w: &mut dyn StateWriter, curve: CubicBezier) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            let held = |y: f32| y.clamp(-p.margin, 1.0 + p.margin);
            m.curve = CubicBezier::new(curve.x1, held(curve.y1), curve.x2, held(curve.y2));
            m.drag = None;
        }
        raise(w, p.canvas.redraw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_square_leaves_room_for_the_margin_and_the_strip() {
        let lay = Lay::of(Vec2::new(220.0, 280.0), 0.25, true);
        let top = lay.screen(0.0, 1.0 + 0.25);
        assert!((top.y - PAD).abs() < 1e-3, "{top:?}");
        let bottom = lay.screen(0.0, -0.25);
        assert!(bottom.y < lay.strip.unwrap().y);
        assert_eq!(lay.point(Vec2::new(-50.0, -500.0)), (0.0, 1.25));
        assert_eq!(lay.held(2.0, -2.0), (1.0, -0.25));
    }

    #[test]
    fn presets_are_the_css_curves() {
        assert_eq!(EasePreset::Linear.bezier().at(0.3), 0.3);
        let ease = EasePreset::Ease.bezier();
        assert_eq!((ease.x1, ease.y1, ease.x2, ease.y2), (0.25, 0.1, 0.25, 1.0));
        assert_eq!(EasePreset::ALL.len(), 5);
    }
}
