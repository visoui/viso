//! A splitter's bar: the divider between two panes that the pointer or the
//! keys move, the panes re-laid out live as it goes. The Rust `Splitter`
//! widget and the view's `Splitter` both wire their bar through
//! [`SplitBar::attach`].
//!
//! Where the bar stands is a [`SplitAt`]: a share of the room the panes
//! divide ([`SplitAt::Fraction`], both panes growing with the splitter), or
//! the leading or trailing pane's extent ([`SplitAt::Start`],
//! [`SplitAt::End`], that pane keeping its size as the splitter resizes, the
//! other taking the rest). A move keeps the kind it was given.
//!
//! Dragging the bar moves it under the pointer, the grab point held; the
//! arrow keys move it by a step (Shift a larger one), Home and End to the
//! ends, and Enter folds the leading pane down to its minimum and back. The
//! panes never shrink below their minimums. Each move rewrites the two
//! panes' sizes in place, a re-layout of the splitter's box, and reports the
//! new place.
//!
//! The bar is the one focusable node, a [`Role::Separator`] named by the
//! splitter's label: a share reports its percentage (0–100), a pinned pane its
//! extent in dp. It shows the resize cursor, and lights under the pointer and
//! while dragged.

use std::cell::Cell;
use std::rc::Rc;

use crate::{
    Axis, BoxStyle, BuildCx, ColorToken, CursorIcon, EventCx, Handle, InteractionStyle, Key,
    Length, NodeId, NodeStore, PointerButtons, PointerPhase, Rect, Role, SemanticState, Semantics,
    Sizing, StateId, StateStore, StateValue,
};

/// Where a splitter's bar stands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SplitAt {
    /// The leading pane's share, `0..=1`, of the room the panes divide (the
    /// splitter's extent less the bar): both panes grow with the splitter.
    Fraction(f32),
    /// The leading pane's extent (dp): it keeps it as the splitter resizes.
    Start(f32),
    /// The trailing pane's extent (dp): it keeps it as the splitter resizes.
    End(f32),
}

impl Default for SplitAt {
    fn default() -> Self {
        SplitAt::Fraction(0.5)
    }
}

/// Which kind of [`SplitAt`] a splitter keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fraction,
    Start,
    End,
}

impl SplitAt {
    fn kind(self) -> Kind {
        match self {
            SplitAt::Fraction(_) => Kind::Fraction,
            SplitAt::Start(_) => Kind::Start,
            SplitAt::End(_) => Kind::End,
        }
    }

    /// The number it holds: a share, or a pane's extent.
    pub fn value(self) -> f32 {
        match self {
            SplitAt::Fraction(v) | SplitAt::Start(v) | SplitAt::End(v) => v,
        }
    }

    /// The leading pane's extent, given the room `free` the panes divide.
    fn lead(self, free: f32) -> f32 {
        match self {
            SplitAt::Fraction(f) => f * free,
            SplitAt::Start(v) => v,
            SplitAt::End(v) => free - v,
        }
    }

    /// The main-axis lengths of the two panes.
    fn lengths(self) -> (Length, Length) {
        match self {
            SplitAt::Fraction(f) => (Length::Fill { weight: f }, Length::Fill { weight: 1.0 - f }),
            SplitAt::Start(v) => (Length::Fixed(v), Length::fill()),
            SplitAt::End(v) => (Length::fill(), Length::Fixed(v)),
        }
    }

    /// Clamped into what its kind can hold.
    pub fn sane(self) -> SplitAt {
        let v = self.value();
        match self {
            SplitAt::Fraction(_) => SplitAt::Fraction(if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.5
            }),
            SplitAt::Start(_) => SplitAt::Start(if v.is_finite() { v.max(0.0) } else { 0.0 }),
            SplitAt::End(_) => SplitAt::End(if v.is_finite() { v.max(0.0) } else { 0.0 }),
        }
    }
}

impl Kind {
    fn at(self, value: f32) -> SplitAt {
        match self {
            Kind::Fraction => SplitAt::Fraction(value),
            Kind::Start => SplitAt::Start(value),
            Kind::End => SplitAt::End(value),
        }
    }

    fn of(n: i32) -> Kind {
        match n {
            1 => Kind::Start,
            2 => Kind::End,
            _ => Kind::Fraction,
        }
    }

    fn index(self) -> i32 {
        match self {
            Kind::Fraction => 0,
            Kind::Start => 1,
            Kind::End => 2,
        }
    }

    /// The place that puts the leading pane at `lead` of `free`.
    fn placing(self, lead: f32, free: f32) -> SplitAt {
        match self {
            Kind::Fraction => SplitAt::Fraction(if free > 0.0 { lead / free } else { 0.5 }),
            Kind::Start => SplitAt::Start(lead),
            Kind::End => SplitAt::End(free - lead),
        }
    }
}

/// How a splitter looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitterStyle {
    /// [`Axis::Row`] sets the panes side by side, [`Axis::Column`] stacks
    /// them.
    pub axis: Axis,
    /// The splitter's own size within its parent; it fills it by default.
    pub size: Sizing,
    /// The bar's thickness on the main axis.
    pub bar_size: f32,
    /// The bar at rest, under the pointer, and dragged.
    pub bar: BoxStyle,
    pub hover: BoxStyle,
    pub drag: BoxStyle,
}

impl Default for SplitterStyle {
    fn default() -> Self {
        SplitterStyle {
            axis: Axis::Row,
            size: Sizing::fill(),
            bar_size: 6.0,
            bar: BoxStyle::solid(ColorToken::Outline.rgba()),
            hover: BoxStyle::solid(ColorToken::Muted.rgba()),
            drag: BoxStyle::solid(ColorToken::Primary.rgba()),
        }
    }
}

/// How far an arrow moves the bar, and with Shift (dp).
const STEP: f32 = 10.0;
const BIG_STEP: f32 = 50.0;

/// What a move of the bar calls with where it stands after it.
pub type OnSplit = Rc<dyn Fn(&mut EventCx<'_>, SplitAt)>;

/// A splitter's nodes: its box, its two panes and the bar between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitNodes {
    pub root: NodeId,
    pub lead: NodeId,
    pub bar: NodeId,
    pub trail: NodeId,
}

/// `main` along `axis`, `cross` across it.
pub fn size_on(axis: Axis, main: Length, cross: Length) -> Sizing {
    match axis {
        Axis::Row => Sizing {
            width: main,
            height: cross,
        },
        Axis::Column => Sizing {
            width: cross,
            height: main,
        },
    }
}

/// A rect's start and extent along `axis`.
fn span(axis: Axis, r: Rect) -> (f32, f32) {
    match axis {
        Axis::Row => (r.x, r.w),
        Axis::Column => (r.y, r.h),
    }
}

/// A wired bar's nodes, the cells its moves go through, and what it reads.
struct Seam {
    nodes: SplitNodes,
    axis: Cell<Axis>,
    bar_size: f32,
    min: Cell<(f32, f32)>,
    /// The value of where the bar stands, in its kind's terms, and the kind.
    at: StateId,
    kind: StateId,
    /// Where on the bar the press took it, along the main axis.
    grab: StateId,
    /// The leading pane's extent before Enter folded it, or NaN.
    unfolded: StateId,
    dragging: StateId,
    on_split: OnSplit,
}

/// The splitter's geometry as an event sees it.
struct Room {
    /// The splitter's main-axis start and the room the panes divide.
    start: f32,
    extent: f32,
    free: f32,
    /// Whether the leading pane lies after the bar (a mirrored row).
    mirrored: bool,
}

fn float(ev: &EventCx<'_>, cell: StateId) -> f32 {
    match ev.get(cell) {
        Some(StateValue::Float(v)) => v,
        _ => f32::NAN,
    }
}

impl Seam {
    fn kind(&self, ev: &EventCx<'_>) -> Kind {
        match ev.get(self.kind) {
            Some(StateValue::Int(n)) => Kind::of(n),
            _ => Kind::Fraction,
        }
    }

    fn room(&self, ev: &EventCx<'_>) -> Option<Room> {
        let axis = self.axis.get();
        let root = ev.rect_of(self.nodes.root)?;
        let (start, extent) = span(axis, root);
        let mirrored = match (ev.rect_of(self.nodes.lead), ev.rect_of(self.nodes.bar)) {
            (Some(lead), Some(bar)) => span(axis, bar).0 < span(axis, lead).0,
            _ => false,
        };
        Some(Room {
            start,
            extent,
            free: (extent - self.bar_size).max(0.0),
            mirrored,
        })
    }

    /// The leading pane's extent as the bar stands now.
    fn lead_now(&self, ev: &EventCx<'_>, room: &Room) -> f32 {
        self.kind(ev).at(float(ev, self.at)).lead(room.free)
    }

    /// The leading pane's extent clamped to both panes' minimums.
    fn clamp(&self, lead: f32, free: f32) -> f32 {
        let min = self.min.get();
        let (lo, hi) = (min.0, free - min.1);
        if lo > hi {
            // No room for both: share the shortfall by the minimums.
            let total = min.0 + min.1;
            return if total > 0.0 {
                free * min.0 / total
            } else {
                free * 0.5
            };
        }
        lead.clamp(lo, hi)
    }

    /// Stand the leading pane at `lead`, reporting the move.
    fn place(&self, ev: &mut EventCx<'_>, room: &Room, lead: f32) {
        let lead = self.clamp(lead, room.free);
        let at = self.kind(ev).placing(lead, room.free);
        if float(ev, self.at) == at.value() {
            return;
        }
        ev.set(self.at, StateValue::Float(at.value()));
        (self.on_split)(ev, at);
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        let Some(p) = ev.pointer() else { return };
        let axis = self.axis.get();
        let main = match axis {
            Axis::Row => p.x,
            Axis::Column => p.y,
        };
        match p.phase {
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                let Some(bar) = ev.rect_of(self.nodes.bar) else {
                    return;
                };
                ev.set(self.grab, StateValue::Float(main - span(axis, bar).0));
                ev.set(self.dragging, StateValue::Bool(true));
                ev.capture_pointer(self.nodes.bar);
                ev.request_focus(self.nodes.bar);
                ev.stop_propagation();
            }
            PointerPhase::Move if p.buttons.contains(PointerButtons::PRIMARY) => {
                if ev.get(self.dragging) != Some(StateValue::Bool(true)) {
                    return;
                }
                let Some(room) = self.room(ev) else { return };
                // Where the bar's leading edge goes, from the splitter's start.
                let edge = main - float(ev, self.grab) - room.start;
                let lead = if room.mirrored {
                    room.extent - edge - self.bar_size
                } else {
                    edge
                };
                self.place(ev, &room, lead);
            }
            PointerPhase::Up if ev.get(self.dragging) == Some(StateValue::Bool(true)) => {
                ev.set(self.dragging, StateValue::Bool(false));
                ev.release_pointer();
            }
            _ => {}
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        let Some(&k) = ev.key() else { return };
        if !k.pressed {
            return;
        }
        let Some(room) = self.room(ev) else { return };
        let now = self.lead_now(ev, &room);
        let step = if k.modifiers.shift { BIG_STEP } else { STEP };
        // The arrows move the bar on screen: in a mirrored row the leading
        // pane is on the right.
        let toward_end = |key: Key| match key {
            Key::Right => Some(!room.mirrored),
            Key::Left => Some(room.mirrored),
            Key::Down => Some(true),
            Key::Up => Some(false),
            _ => None,
        };
        let lead = match k.key {
            Key::Home => 0.0,
            Key::End => room.free,
            Key::Enter => {
                let unfolded = float(ev, self.unfolded);
                if unfolded.is_nan() || now > self.min.get().0 + 0.5 {
                    ev.set(self.unfolded, StateValue::Float(now));
                    0.0
                } else {
                    ev.set(self.unfolded, StateValue::Float(f32::NAN));
                    unfolded
                }
            }
            key => match toward_end(key) {
                Some(true) => now + step,
                Some(false) => now - step,
                None => return,
            },
        };
        ev.stop_propagation();
        if k.key != Key::Enter {
            ev.set(self.unfolded, StateValue::Float(f32::NAN));
        }
        self.place(ev, &room, lead);
    }

    /// Size the panes and the bar, and report the bar's value, for where it
    /// stands.
    fn show(&self, store: &mut NodeStore, at: SplitAt) {
        let axis = self.axis.get();
        let (lead, trail) = at.lengths();
        let fill = Length::fill();
        store.set_fixed_size(self.nodes.lead, size_on(axis, lead, fill));
        store.set_fixed_size(self.nodes.trail, size_on(axis, trail, fill));
        store.set_fixed_size(
            self.nodes.bar,
            size_on(axis, Length::Fixed(self.bar_size), fill),
        );
        let state = match at {
            SplitAt::Fraction(f) => SemanticState::slider(f * 100.0, 0.0, 100.0),
            SplitAt::Start(v) | SplitAt::End(v) => SemanticState {
                value: Some(v),
                ..SemanticState::default()
            },
        };
        store.set_semantic_state(self.nodes.bar, state);
    }

    fn cursor(&self) -> CursorIcon {
        match self.axis.get() {
            Axis::Row => CursorIcon::ResizeCol,
            Axis::Column => CursorIcon::ResizeRow,
        }
    }
}

/// A splitter's bar, wired to move between its panes.
#[derive(Clone)]
pub struct SplitBar(Rc<Seam>);

impl SplitBar {
    /// Wire `nodes.bar` to move between `nodes.lead` and `nodes.trail`
    /// inside `nodes.root`, laid along `style.axis`, named `label`, standing
    /// at `at`; neither pane shrinks below its side of `min`. Each move
    /// calls `on_split` with where the bar stands after it.
    pub fn attach(
        cx: &mut BuildCx<'_>,
        nodes: SplitNodes,
        style: &SplitterStyle,
        label: &str,
        min: (f32, f32),
        at: SplitAt,
        on_split: OnSplit,
    ) -> SplitBar {
        let at = at.sane();
        let seam = Rc::new(Seam {
            nodes,
            axis: Cell::new(style.axis),
            bar_size: style.bar_size,
            min: Cell::new((min.0.max(0.0), min.1.max(0.0))),
            at: cx.state(StateValue::Float(at.value())),
            kind: cx.state(StateValue::Int(at.kind().index())),
            grab: cx.state(StateValue::Float(0.0)),
            unfolded: cx.state(StateValue::Float(f32::NAN)),
            dragging: cx.state(StateValue::Bool(false)),
            on_split,
        });
        let hover = cx.state(StateValue::Bool(false));
        let bar = Handle::of(nodes.bar);
        cx.cursor(bar, seam.cursor());
        cx.interaction_style(
            bar,
            InteractionStyle {
                resting: style.bar,
                hover: style.hover,
                pressed: style.drag,
                pressed_cell: Some(seam.dragging),
                hover_cell: Some(hover),
            },
        );
        cx.focusable(bar, true);
        cx.semantics(bar, Semantics::role(Role::Separator).with_label(label));
        let pointer = Rc::clone(&seam);
        cx.on_pointer(bar, move |ev| match ev.pointer().map(|p| p.phase) {
            Some(PointerPhase::Enter) => {
                ev.set(hover, StateValue::Bool(true));
            }
            Some(PointerPhase::Leave) => {
                ev.set(hover, StateValue::Bool(false));
            }
            _ => pointer.pointer(ev),
        });
        let key = Rc::clone(&seam);
        cx.on_key(bar, move |ev| key.key(ev));
        let shown = Rc::clone(&seam);
        cx.structure(|s| {
            seam.show(s.store, at);
            s.store
                .add_structure_hook(nodes.bar, [shown.at, shown.kind], move |s, _| {
                    let (Some(StateValue::Float(v)), Some(StateValue::Int(k))) =
                        (s.states.get(shown.at), s.states.get(shown.kind))
                    else {
                        return;
                    };
                    if s.store.arena().is_live(shown.nodes.bar) {
                        shown.show(s.store, Kind::of(k).at(v));
                    }
                });
        });
        SplitBar(seam)
    }

    /// Stand the bar at `at`, as code tells it: no move is reported.
    pub fn set(&self, states: &mut StateStore, at: SplitAt) {
        let at = at.sane();
        states.set(self.0.at, StateValue::Float(at.value()));
        states.set(self.0.kind, StateValue::Int(at.kind().index()));
    }

    /// Keep the leading pane at least `min.0` and the trailing one at least
    /// `min.1` across (dp) when the bar moves.
    pub fn set_min(&self, min: (f32, f32)) {
        self.0.min.set((min.0.max(0.0), min.1.max(0.0)));
    }

    /// Lay the panes along `axis`, standing the bar at `at`.
    pub fn set_axis(&self, store: &mut NodeStore, axis: Axis, at: SplitAt) {
        if self.0.axis.get() == axis {
            return;
        }
        self.0.axis.set(axis);
        store.set_cursor(self.0.nodes.bar, Some(self.0.cursor()));
        self.0.show(store, at.sane());
    }

    /// Name the bar `label`.
    pub fn set_label(&self, store: &mut NodeStore, label: &str) {
        let mut semantics = store
            .semantics(self.0.nodes.bar)
            .cloned()
            .unwrap_or_else(|| Semantics::role(Role::Separator));
        if semantics.label.as_deref() == Some(label) {
            return;
        }
        semantics.label = Some(label.to_owned());
        store.set_semantics(self.0.nodes.bar, semantics);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_lays_out_and_reads_back_the_leading_pane() {
        let free = 400.0;
        for at in [
            SplitAt::Fraction(0.25),
            SplitAt::Start(100.0),
            SplitAt::End(300.0),
        ] {
            assert_eq!(at.lead(free), 100.0, "{at:?}");
            assert_eq!(at.kind().placing(100.0, free), at);
            assert_eq!(Kind::of(at.kind().index()), at.kind());
        }
        assert_eq!(
            SplitAt::Fraction(0.25).lengths(),
            (Length::Fill { weight: 0.25 }, Length::Fill { weight: 0.75 })
        );
        assert_eq!(
            SplitAt::End(80.0).lengths(),
            (Length::fill(), Length::Fixed(80.0))
        );
        assert_eq!(SplitAt::Fraction(2.0).sane(), SplitAt::Fraction(1.0));
        assert_eq!(SplitAt::Start(f32::NAN).sane(), SplitAt::Start(0.0));
    }
}
