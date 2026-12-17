//! The [`Rating`] control — a row of stars choosing a score.
//!
//! The row is one focusable slider: a press on a star sets the score to it
//! (a press on the current score clears it, when [`Rating::clearable`]),
//! Left and Right step it, Home and End go to none and to all. The stars up to
//! the score fill; the rest show their outline. Each change writes the score's
//! int cell and fires `on_change`; the stars repaint through a structure hook.
//! A read-only rating shows a score and takes no input. The `Rating`
//! widget and the view's `Rating` node both build it ([`RatingParts`]).
//!
//! ```
//! use viso_ui::rating::rating;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let stars = rating(3).max(5).on_change(|_ev, score| {
//!     let _ = score;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! stars.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::cell_number::{held_number, int_like};
use crate::part_writes::PartWrites;
use crate::press::{pressed_key, stack};
use crate::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, Component, Content, DispatchPhase, EventCx, Handle,
    Haptic, Key, LeafStyle, NodeId, PathCmd, Point, PointerButtons, Rgba, Role, SemanticState,
    Semantics, Sizing, StateId, StateValue, Stroke, StructureCx, Vec2,
};

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, u32)>>>>;

/// The look of a [`Rating`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RatingStyle {
    /// Each star's side.
    pub star: f32,
    /// The space between stars.
    pub gap: f32,
    /// A filled star.
    pub on: Rgba,
    /// An empty star's outline.
    pub off: Rgba,
}

impl Default for RatingStyle {
    fn default() -> Self {
        RatingStyle {
            star: 22.0,
            gap: 4.0,
            on: Rgba {
                r: 0.98,
                g: 0.73,
                b: 0.13,
                a: 1.0,
            },
            off: ColorToken::Foreground.alpha(0.35),
        }
    }
}

/// Stars choosing a score. See the [module docs](self).
pub struct Rating {
    value: u32,
    max: u32,
    clearable: bool,
    read_only: bool,
    label: Option<String>,
    cell: Option<StateId>,
    style: RatingStyle,
    on_change: OnChange,
}

/// A rating showing `value` of five stars.
pub fn rating(value: u32) -> Rating {
    Rating {
        value,
        max: 5,
        clearable: false,
        read_only: false,
        label: None,
        cell: None,
        style: RatingStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// A five-pointed star's outline in a square of `side`.
pub fn star(side: f32) -> Vec<PathCmd> {
    let c = side / 2.0;
    let (outer, inner) = (side / 2.0, side * 0.2);
    let mut cmds = Vec::with_capacity(11);
    for i in 0..10 {
        let r = if i % 2 == 0 { outer } else { inner };
        let a = std::f32::consts::PI * (i as f32) / 5.0 - std::f32::consts::FRAC_PI_2;
        let p = Point {
            x: c + r * a.cos(),
            y: c + 0.05 * side + r * a.sin(),
        };
        cmds.push(if i == 0 {
            PathCmd::MoveTo(p)
        } else {
            PathCmd::LineTo(p)
        });
    }
    cmds.push(PathCmd::Close);
    cmds
}

/// The score after `key` from `now`, out of `max`.
pub fn step(now: u32, max: u32, key: Key) -> Option<u32> {
    Some(match key {
        Key::Right | Key::Up => (now + 1).min(max),
        Key::Left | Key::Down => now.saturating_sub(1),
        Key::Home => 0,
        Key::End => max,
        _ => return None,
    })
}

impl Rating {
    /// Out of `max` stars (defaults to five).
    pub fn max(mut self, max: u32) -> Self {
        self.max = max.max(1);
        self
    }

    /// Let a press on the current score clear it.
    pub fn clearable(mut self, clearable: bool) -> Self {
        self.clearable = clearable;
        self
    }

    /// Show the score alone, taking no input.
    pub fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Keep the score in int cell `cell`.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    /// Call `handler` with each new score.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, u32) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`RatingStyle`].
    pub fn style(mut self, style: RatingStyle) -> Self {
        self.style = style;
        self
    }
}

fn score(v: Option<StateValue>) -> u32 {
    held_number(v).map_or(0, |n| n.round().max(0.0) as u32)
}

/// A built rating's parts: its row of stars and the cell its score lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RatingParts {
    root: NodeId,
    cell: StateId,
}

impl RatingParts {
    /// The row of stars.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// The score it shows.
    pub fn score(&self, s: &dyn PartWrites) -> u32 {
        score(s.get(self.cell))
    }

    /// Show `score`, written from outside: no report.
    pub fn set_score(&self, s: &mut StructureCx<'_>, score: u32) {
        let held = s.states.get(self.cell);
        let value = int_like(held, i64::from(score));
        if held != Some(value) {
            s.states.set(self.cell, value);
        }
    }
}

impl Component for Rating {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl Rating {
    /// Builds the rating, returning its parts.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> RatingParts {
        let style = self.style;
        let max = self.max;
        let cell = self
            .cell
            .unwrap_or_else(|| cx.state(StateValue::Int(self.value.min(max) as i32)));
        let outline = star(style.star);
        let natural = Vec2 {
            x: style.star,
            y: style.star,
        };
        let mut stars: Vec<Handle> = Vec::with_capacity(max as usize);
        let root = cx.flex(stack(Axis::Row, style.gap, Align::Center), |cx| {
            for _ in 0..max {
                let leaf = cx.leaf(LeafStyle {
                    size: Sizing::fixed(style.star, style.star),
                    style: BoxStyle::NONE,
                });
                cx.path(
                    leaf,
                    outline.clone(),
                    None,
                    Some(Stroke::new(1.5, style.off)),
                    natural,
                );
                stars.push(leaf);
            }
        });
        let mut semantics = Semantics::role(Role::Slider);
        semantics.label = Some(self.label.clone().unwrap_or_else(|| "Rating".into()));
        cx.semantics(root, semantics);
        cx.bind_semantic_state(root, move |cx| {
            SemanticState::slider(score(cx.get(cell)) as f32, 0.0, max as f32)
        });
        let paint: Vec<NodeId> = stars.iter().map(|h| h.id()).collect();
        cx.structure(|s| {
            let show = move |s: &mut StructureCx<'_>| {
                let now = score(s.states.get(cell));
                for (i, &id) in paint.iter().enumerate() {
                    let on = (i as u32) < now;
                    s.store.set_content_payload(
                        id,
                        Content::Path {
                            cmds: outline.clone(),
                            fill: on.then_some(style.on),
                            stroke: (!on).then(|| Stroke::new(1.5, style.off)),
                            natural,
                        },
                    );
                }
            };
            show(s);
            s.store
                .add_structure_hook(root.id(), [cell], move |s, _| show(s));
        });
        let parts = RatingParts {
            root: root.id(),
            cell,
        };
        if self.read_only {
            return parts;
        }
        cx.focusable(root, true);
        let set = {
            let on_change = Rc::clone(&self.on_change);
            Rc::new(move |ev: &mut EventCx<'_>, to: u32| {
                if score(ev.get(cell)) == to {
                    return;
                }
                ev.set(cell, int_like(ev.get(cell), i64::from(to)));
                ev.feedback(Haptic::Selection);
                if let Some(f) = on_change.borrow_mut().as_mut() {
                    f(ev, to);
                }
            })
        };
        let clearable = self.clearable;
        for (i, &leaf) in stars.iter().enumerate() {
            let set = Rc::clone(&set);
            cx.on_pointer(leaf, move |ev| {
                if ev.phase() == DispatchPhase::Capture {
                    return;
                }
                let Some(p) = ev.pointer().copied() else {
                    return;
                };
                if p.released(PointerButtons::PRIMARY) {
                    let n = i as u32 + 1;
                    let to = if clearable && score(ev.get(cell)) == n {
                        0
                    } else {
                        n
                    };
                    set(ev, to);
                }
            });
        }
        cx.on_key(root, move |ev| {
            let Some(key) = pressed_key(ev) else { return };
            if let Some(to) = step(score(ev.get(cell)), max, key) {
                ev.stop_propagation();
                set(ev, to);
            }
        });
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_step_the_score_within_its_stars() {
        assert_eq!(step(3, 5, Key::Right), Some(4));
        assert_eq!(step(5, 5, Key::Right), Some(5));
        assert_eq!(step(0, 5, Key::Left), Some(0));
        assert_eq!(step(2, 5, Key::End), Some(5));
        assert_eq!(step(2, 5, Key::Home), Some(0));
        assert_eq!(step(2, 5, Key::Tab), None);
        assert_eq!(star(20.0).len(), 11);
    }
}
