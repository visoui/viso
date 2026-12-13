//! What the drawn editors share: a canvas of stacked drawings with
//! focusable marks over them, the cells that tell it to redraw, and the
//! primitives it draws with.
//!
//! A canvas is a stack whose first children are drawing leaves filling it —
//! a still layer redrawn only when the canvas resizes, and a live one
//! redrawn when its model changes — and whose last children are small
//! focusable leaves, one for each thing on it the keyboard and assistive
//! technology reach (a gradient's stop, a curve's point, a handle). The marks
//! draw nothing; each is translated over the thing it stands for, so its
//! bounds are where the thing is drawn and an assistive click lands on it.
//!
//! The editor's handlers change its model and raise its redraw cell; one
//! structure hook over that cell and the two cells holding the canvas's
//! laid-out size redraws it in that frame's flush. The size cells follow the
//! node's laid-out size through a size notice, so the drawings are always
//! drawn at the size they show at, never stretched.

use std::sync::Arc;

use viso_render::{Path, Quad};
use viso_ui::{
    BoxStyle, BuildCx, DispatchPhase, Drawing, EventCx, Handle, LeafStyle, Length, Modifiers,
    NodeId, NodeStore, Notice, NoticeKinds, PathCmd, Point, PointerButtons, Primitive, Rect, Rgba,
    Role, Semantics, Sizing, StackStyle, StateId, StateStore, StateValue, StateWriter, Stroke,
    StructureCx, Vec2,
};

/// What a canvas is built from.
pub(crate) struct CanvasSpec {
    /// Its size within its parent; a `Fit` axis takes `natural`.
    pub size: Sizing,
    /// Its size along a `Fit` axis, and until it is first laid out along
    /// any other.
    pub natural: Vec2,
    /// How many drawing layers it stacks, the bottom first.
    pub layers: usize,
    /// How many focusable marks lie over them.
    pub marks: usize,
    /// The size of each mark.
    pub mark: Vec2,
    /// Whether the marks take the focus themselves, or only stand for a
    /// part of a canvas that keeps it.
    pub focusable: bool,
}

/// A built canvas.
#[derive(Debug, Clone)]
pub(crate) struct Canvas {
    /// The stack holding it all.
    pub root: Handle,
    /// Its drawing leaves, the bottom first.
    pub layers: Vec<NodeId>,
    /// Its marks, in focus order; hidden until shown.
    pub marks: Vec<NodeId>,
    /// The same marks' handles, to give them handlers.
    pub mark_handles: Vec<Handle>,
    /// The cell its handlers raise to redraw it.
    pub redraw: StateId,
    /// Its laid-out width and height.
    pub width: StateId,
    pub height: StateId,
    /// The size of each mark.
    pub mark: Vec2,
}

/// `size` with each `Fit` axis at `natural`'s.
fn sized(size: Sizing, natural: Vec2) -> Sizing {
    let fit = |l: Length, v: f32| match l {
        Length::Fit => Length::Fixed(v),
        l => l,
    };
    Sizing {
        width: fit(size.width, natural.x),
        height: fit(size.height, natural.y),
    }
}

/// The size a canvas of `size` starts drawn at: its fixed axes, else its
/// natural ones.
fn first_size(size: Sizing, natural: Vec2) -> Vec2 {
    let at = |l: Length, v: f32| match l {
        Length::Fixed(f) => f,
        _ => v,
    };
    Vec2::new(at(size.width, natural.x), at(size.height, natural.y))
}

impl Canvas {
    /// Builds a canvas into `cx`.
    pub fn build(cx: &mut BuildCx<'_>, spec: CanvasSpec) -> Canvas {
        let start = first_size(spec.size, spec.natural);
        let redraw = cx.state(StateValue::Int(0));
        let width = cx.state(StateValue::Float(start.x));
        let height = cx.state(StateValue::Float(start.y));
        let mut layers = Vec::with_capacity(spec.layers);
        let mut mark_handles = Vec::with_capacity(spec.marks);
        let root = cx.stack(
            StackStyle {
                size: sized(spec.size, spec.natural),
                ..StackStyle::default()
            },
            |cx| {
                for _ in 0..spec.layers {
                    let layer = cx.drawing(Sizing::fill(), Drawing::new(Vec::new(), Vec2::ZERO));
                    cx.semantics(layer, Semantics::role(Role::Group).with_hidden(true));
                    layers.push(layer.id());
                }
                for _ in 0..spec.marks {
                    let mark = cx.leaf(LeafStyle {
                        size: Sizing::fixed(spec.mark.x, spec.mark.y),
                        style: BoxStyle::NONE,
                    });
                    if spec.focusable {
                        cx.focusable(mark, true);
                        cx.focus_ring(mark, false);
                    }
                    cx.set_hidden(mark, true);
                    mark_handles.push(mark);
                }
            },
        );
        cx.watch(
            root,
            NoticeKinds::SIZE,
            Box::new(move |notice, states| {
                if let Notice::Size(size) = *notice {
                    states.set(width, StateValue::Float(size.x));
                    states.set(height, StateValue::Float(size.y));
                }
            }),
        );
        Canvas {
            root,
            layers,
            marks: mark_handles.iter().map(|m| m.id()).collect(),
            mark_handles,
            redraw,
            width,
            height,
            mark: spec.mark,
        }
    }

    /// The size it is drawn at.
    pub fn size(&self, states: &StateStore) -> Vec2 {
        let f = |id| match states.get(id) {
            Some(StateValue::Float(v)) => v,
            _ => 0.0,
        };
        Vec2::new(f(self.width), f(self.height))
    }

    /// Registers `draw` to redraw it whenever its model or its size changes,
    /// and runs it once now. `draw` is told whether the size changed, which
    /// the still layers redraw on.
    pub fn on_redraw(
        &self,
        cx: &mut BuildCx<'_>,
        mut draw: impl FnMut(&mut StructureCx<'_>, Vec2, bool) + 'static,
    ) {
        let canvas = self.clone();
        cx.structure(move |s| {
            let size = canvas.size(s.states);
            draw(s, size, true);
            let (w, h) = (canvas.width, canvas.height);
            s.store.add_structure_hook(
                canvas.root.id(),
                [canvas.redraw, w, h],
                move |s, changed| {
                    let resized = changed.contains(&w) || changed.contains(&h);
                    let size = canvas.size(s.states);
                    draw(s, size, resized);
                },
            );
        });
    }

    /// Shows mark `i` centred on `at`, or hides it.
    pub fn place_mark(&self, store: &mut NodeStore, i: usize, at: Option<Vec2>) {
        let Some(&mark) = self.marks.get(i) else {
            return;
        };
        match at {
            Some(at) => {
                store.set_hidden(mark, false);
                let to = Vec2::new(at.x - self.mark.x * 0.5, at.y - self.mark.y * 0.5);
                store.set_translate(mark, to);
            }
            None => store.set_hidden(mark, true),
        }
    }

    /// Which mark `node` is.
    pub fn mark_of(&self, node: NodeId) -> Option<usize> {
        self.marks.iter().position(|&m| m == node)
    }
}

/// Raises `redraw`, so the canvas it belongs to redraws in this frame's
/// flush.
pub(crate) fn raise(w: &mut dyn StateWriter, redraw: StateId) {
    let n = match w.read(redraw) {
        Some(StateValue::Int(n)) => n,
        _ => 0,
    };
    w.set(redraw, StateValue::Int(n.wrapping_add(1)));
}

/// What a pointer sample asks of a canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Gesture {
    /// A primary press.
    Press,
    /// A move with the primary button held.
    Drag,
    /// The primary button let go.
    Release,
}

/// A pointer sample under dispatch on canvas `root`: what it asks, where it
/// is from the canvas's top-left corner, and the modifiers held. The
/// capture leg of a sample routed to a mark is skipped, so each sample is
/// read once.
pub(crate) fn gesture(ev: &EventCx<'_>, root: NodeId) -> Option<(Gesture, Vec2, Modifiers)> {
    if ev.phase() == DispatchPhase::Capture {
        return None;
    }
    let p = *ev.pointer()?;
    let rect = ev.rect_of(root)?;
    let at = Vec2::new(p.x - rect.x, p.y - rect.y);
    let gesture = if p.pressed(PointerButtons::PRIMARY) {
        Gesture::Press
    } else if p.released(PointerButtons::PRIMARY) {
        Gesture::Release
    } else if p.phase == viso_ui::PointerPhase::Move && p.buttons.contains(PointerButtons::PRIMARY)
    {
        Gesture::Drag
    } else {
        return None;
    };
    Some((gesture, at, p.modifiers))
}

/// How far an arrow key moves a value: a hundredth, or a tenth with Shift.
pub(crate) fn nudge(modifiers: Modifiers) -> f32 {
    if modifiers.shift { 0.1 } else { 0.01 }
}

/// Primitives drawn into one layer, kept between redraws so a redraw reuses
/// their room.
#[derive(Debug, Default)]
pub(crate) struct Ink {
    out: Vec<Primitive>,
}

impl Ink {
    /// A filled rect of `color`, rounded by `radius`, its edge stroked by
    /// `border` of `width` (none when `width` is zero).
    pub fn quad(&mut self, rect: Rect, color: Rgba, radius: f32, border: (f32, Rgba)) {
        self.out.push(Primitive::Quad(Quad {
            rect,
            color,
            radius,
            border: viso_render::Border {
                width: border.0,
                color: border.1,
            },
        }));
    }

    /// A disc of radius `r` about `at`.
    pub fn disc(&mut self, at: Vec2, r: f32, color: Rgba, border: (f32, Rgba)) {
        let rect = Rect::new(at.x - r, at.y - r, r * 2.0, r * 2.0);
        self.quad(rect, color, r, border);
    }

    /// A ring of radius `r` about `at`, `width` thick inside it.
    pub fn ring(&mut self, at: Vec2, r: f32, width: f32, color: Rgba) {
        self.disc(at, r, Rgba::TRANSPARENT, (width, color));
    }

    /// An open path through `cmds`, stroked `width` wide with round ends.
    pub fn stroke(&mut self, cmds: Vec<PathCmd>, width: f32, color: Rgba) {
        let mut stroke = Stroke::new(width, color);
        stroke.cap = viso_ui::LineCap::Round;
        stroke.join = viso_ui::LineJoin::Round;
        self.out.push(Primitive::Path(Box::new(Path {
            cmds,
            fill: None,
            stroke: Some(stroke),
            shadow: None,
            paint: Default::default(),
        })));
    }

    /// A straight line from `a` to `b`.
    pub fn line(&mut self, a: Vec2, b: Vec2, width: f32, color: Rgba) {
        self.stroke(vec![move_to(a), line_to(b)], width, color);
    }

    /// Any primitive.
    pub fn push(&mut self, p: Primitive) {
        self.out.push(p);
    }

    /// Makes layer `id` draw what was inked, as a drawing of `size`, and
    /// empties the ink for the next redraw.
    pub fn show(&mut self, store: &mut NodeStore, id: NodeId, size: Vec2) {
        let primitives: Arc<[Primitive]> = self.out.drain(..).collect();
        store.set_drawing(id, Drawing::new(primitives, size));
    }
}

/// A path's move to `p`.
pub(crate) fn move_to(p: Vec2) -> PathCmd {
    PathCmd::MoveTo(Point::new(p.x, p.y))
}

/// A path's line to `p`.
pub(crate) fn line_to(p: Vec2) -> PathCmd {
    PathCmd::LineTo(Point::new(p.x, p.y))
}

/// A path's cubic to `p` pulled by `c1` and `c2`.
pub(crate) fn cubic_to(c1: Vec2, c2: Vec2, p: Vec2) -> PathCmd {
    PathCmd::CubicTo(
        Point::new(c1.x, c1.y),
        Point::new(c2.x, c2.y),
        Point::new(p.x, p.y),
    )
}

/// The colours an editor draws with, each a theme token or given by value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorColors {
    /// The panel the editor draws on.
    pub surface: Rgba,
    /// Grid lines and frames.
    pub grid: Rgba,
    /// The edited curve, and filled cells.
    pub ink: Rgba,
    /// What is selected.
    pub accent: Rgba,
    /// The ring of what has the keyboard focus.
    pub focus: Rgba,
    /// The face of a handle.
    pub handle: Rgba,
}

impl Default for EditorColors {
    fn default() -> Self {
        use viso_ui::ColorToken;
        EditorColors {
            surface: ColorToken::Surface.rgba(),
            grid: ColorToken::Outline.alpha(0.6),
            ink: ColorToken::Primary.rgba(),
            accent: ColorToken::Accent.rgba(),
            focus: ColorToken::FocusRing.rgba(),
            handle: Rgba::new(1.0, 1.0, 1.0, 1.0),
        }
    }
}

impl EditorColors {
    /// These colours with each token taken from `store`'s palette.
    pub(crate) fn resolved(&self, store: &NodeStore) -> EditorColors {
        let p = store.palette();
        EditorColors {
            surface: p.resolve(self.surface),
            grid: p.resolve(self.grid),
            ink: p.resolve(self.ink),
            accent: p.resolve(self.accent),
            focus: p.resolve(self.focus),
            handle: p.resolve(self.handle),
        }
    }
}

/// `c` at `alpha` times its opacity.
pub(crate) fn faded(c: Rgba, alpha: f32) -> Rgba {
    Rgba {
        a: c.a * alpha,
        ..c
    }
}

/// A shared change callback, taken out of its cell while it runs.
pub(crate) type Callback<T> = std::rc::Rc<std::cell::RefCell<Option<Box<T>>>>;

/// A callback cell holding nothing yet.
pub(crate) fn callback<T: ?Sized>() -> Callback<T> {
    std::rc::Rc::new(std::cell::RefCell::new(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fit_axis_takes_the_natural_size() {
        let s = sized(
            Sizing {
                width: Length::Fit,
                height: Length::Fixed(40.0),
            },
            Vec2::new(200.0, 80.0),
        );
        assert_eq!(s.width, Length::Fixed(200.0));
        assert_eq!(s.height, Length::Fixed(40.0));
        let first = first_size(Sizing::fill(), Vec2::new(200.0, 80.0));
        assert_eq!(first, Vec2::new(200.0, 80.0));
    }

    #[test]
    fn ink_shows_once_and_empties() {
        let mut store = NodeStore::new();
        let id = BuildCx::new(&mut store)
            .drawing(
                Sizing::fixed(10.0, 10.0),
                Drawing::new(Vec::new(), Vec2::ZERO),
            )
            .id();
        let mut ink = Ink::default();
        ink.disc(
            Vec2::new(5.0, 5.0),
            2.0,
            Rgba::new(1.0, 0.0, 0.0, 1.0),
            (0.0, Rgba::TRANSPARENT),
        );
        ink.line(
            Vec2::ZERO,
            Vec2::new(10.0, 10.0),
            1.0,
            Rgba::new(0.0, 0.0, 0.0, 1.0),
        );
        ink.show(&mut store, id, Vec2::new(10.0, 10.0));
        assert_eq!(store.drawing(id).unwrap().primitives().len(), 2);
        assert!(ink.out.is_empty());
    }
}
