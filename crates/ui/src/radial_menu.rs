//! A radial menu — commands round a ring that opens centred on the press
//! that asks for it, each picked by the direction the pointer moves in.
//!
//! A [`radial_menu`] holds [`RadialItem`]s, laid clockwise from the top in
//! equal wedges of a ring with a hole in its middle. A secondary press
//! (Control and press on Apple systems), a long press and, off Apple
//! systems, the menu key or Shift+F10 on its content open it there;
//! [`RadialMenuHandle::open_at`] opens it anywhere. The ring is an anchored
//! layer, shifted to stay in the window.
//!
//! The pointer: the wedge in the direction of the pointer from the ring's
//! centre lights up, however far out the pointer goes; over the hole none
//! does. Once it has swept [`RADIAL_SWEEP`] from where the menu opened, the
//! release of the press that opened it picks the lit item (over the hole it
//! closes the menu), so a press, flick and release picks in one gesture;
//! released without a sweep, the menu stays open and a later click on a
//! wedge picks it. A click in the hole or a press outside closes it.
//!
//! The keyboard: an arrow, Tab or Shift+Tab moves the highlight round the
//! enabled items, Right and Down clockwise, Home and End to the first and
//! last; typing a letter jumps to the next item starting with it; Enter and
//! Space pick the highlighted item; Escape closes. A closed menu gives the
//! focus back to where it was.
//!
//! Semantics: the ring is a `menu` of `menuitem`s, a disabled one marked so;
//! the focus follows the highlight so assistive technology reads each item.
//!
//! Invalidation: the ring builds once with its content; opening and closing
//! show and hide it, and a highlight shows one wedge and hides another.
//!
//! [`RadialParts::build`] builds the ring alone inside a node built already,
//! anchored to it, for a node that hands the parts its pointer and key
//! events ([`RadialParts::pointer`], [`RadialParts::key`]) to open it: a
//! view's `RadialMenu`.
//!
//! ```
//! use viso_ui::radial_menu::{radial_item, radial_menu};
//! use viso_ui::{BoxStyle, BuildCx, LeafStyle, NodeStore, Sizing};
//!
//! let mut store = NodeStore::new();
//! let mut cx = BuildCx::new(&mut store);
//! radial_menu()
//!     .item(radial_item("Copy").on_pick(|_| {}))
//!     .item(radial_item("Paste"))
//!     .item(radial_item("Delete").disabled())
//!     .content(|cx| {
//!         cx.leaf(LeafStyle { size: Sizing::fixed(200.0, 120.0), style: BoxStyle::NONE });
//!     })
//!     .build(&mut cx);
//! ```

use std::cell::{Cell, RefCell};
use std::f32::consts::TAU;
use std::rc::Rc;

use crate::press::{caption_leaf, line};
use crate::{
    Align, AnchorAlign, Anchoring, Axis, BoxStyle, BuildCx, ColorToken, Component, Controls,
    DispatchPhase, EventCx, FlexStyle, Handle, ImeEvent, Justify, Key, LeafStyle, NodeId, PathCmd,
    PointerButtons, PointerPhase, Rgba, Role, Semantics, Shadow, Side, Sizing, StackStyle, Stroke,
    Vec2,
};

/// How far the pointer moves from where the menu opened before its release
/// picks rather than leaves the menu open.
pub const RADIAL_SWEEP: f32 = 12.0;

type Pick = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;
type Content = Box<dyn Fn(&mut BuildCx<'_>)>;

/// One command of a radial menu. Construct one with [`radial_item`].
#[derive(Clone)]
pub struct RadialItem {
    label: String,
    enabled: bool,
    pick: Option<Pick>,
}

/// A radial menu item labelled `label`.
pub fn radial_item(label: impl Into<String>) -> RadialItem {
    RadialItem {
        label: label.into(),
        enabled: true,
        pick: None,
    }
}

impl RadialItem {
    /// Dim it and let it take no pick.
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Run `f` when it is picked, after the menu closes.
    pub fn on_pick(mut self, f: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.pick = Some(Rc::new(RefCell::new(f)));
        self
    }
}

/// How a radial menu looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RadialMenuStyle {
    /// The ring's outer radius.
    pub radius: f32,
    /// The radius of the hole in its middle.
    pub hole: f32,
    /// The room between two wedges.
    pub gap: f32,
    /// The box each item's label is centred in.
    pub label_box: Vec2,
    pub font_size: f32,
    /// The wedges' fill.
    pub fill: Rgba,
    /// The wedges' outline.
    pub outline: Rgba,
    /// The lit wedge's fill, over its own.
    pub highlight: Rgba,
    /// The hole's fill.
    pub hub: Rgba,
    pub text: Rgba,
    /// A disabled item's label.
    pub quiet: Rgba,
    pub shadow: Option<Shadow>,
}

impl Default for RadialMenuStyle {
    fn default() -> Self {
        RadialMenuStyle {
            radius: 96.0,
            hole: 30.0,
            gap: 3.0,
            label_box: Vec2::new(72.0, 20.0),
            font_size: 13.0,
            fill: ColorToken::Surface.rgba(),
            outline: ColorToken::Outline.rgba(),
            highlight: ColorToken::Primary.alpha(0.22),
            hub: ColorToken::Background.rgba(),
            text: ColorToken::OnSurface.rgba(),
            quiet: ColorToken::Muted.rgba(),
            shadow: Some(Shadow::FLOATING),
        }
    }
}

crate::control_handle! {
    /// A handle an application captures to open and close a built radial
    /// menu from its own handlers: `Copy`, an id alone. Once the menu is
    /// gone, every call is a no-op.
    pub struct RadialMenuHandle;
}

impl RadialMenuHandle {
    /// Open the menu centred on window point `at`, its first item lit for
    /// the keyboard.
    pub fn open_at(self, ev: &mut EventCx<'_>, at: Vec2) {
        if let Some(menu) = ev.control::<RadialState>(self.0) {
            menu.open(ev, at, None, true);
        }
    }

    /// Close the menu.
    pub fn close(self, ev: &mut EventCx<'_>) {
        if let Some(menu) = ev.control::<RadialState>(self.0) {
            menu.close(ev);
        }
    }

    /// Whether the menu shows.
    pub fn is_open(self, cx: &impl Controls) -> bool {
        cx.control::<RadialState>(self.0)
            .is_some_and(|menu| menu.open.get())
    }

    /// The item lit now, if any.
    pub fn lit(self, cx: &impl Controls) -> Option<usize> {
        cx.control::<RadialState>(self.0)?.lit.get()
    }
}

/// Items round a ring over a region a press on which opens it. Construct one
/// with [`radial_menu`].
pub struct RadialMenu {
    items: Vec<RadialItem>,
    content: Option<Content>,
    size: Sizing,
    style: RadialMenuStyle,
    label: Option<String>,
    handle: Option<RadialMenuHandle>,
}

/// A radial menu with no items yet.
pub fn radial_menu() -> RadialMenu {
    RadialMenu {
        items: Vec::new(),
        content: None,
        size: Sizing::fill(),
        style: RadialMenuStyle::default(),
        label: None,
        handle: None,
    }
}

impl RadialMenu {
    /// Add `item`, after the ones before it clockwise.
    pub fn item(mut self, item: RadialItem) -> Self {
        self.items.push(item);
        self
    }

    /// Add `items`.
    pub fn items(mut self, items: impl IntoIterator<Item = RadialItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Set the content a press on which opens the menu.
    pub fn content(mut self, content: impl Fn(&mut BuildCx<'_>) + 'static) -> Self {
        self.content = Some(Box::new(content));
        self
    }

    /// Set the content's size within its parent (default: its room).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    pub fn style(mut self, style: RadialMenuStyle) -> Self {
        self.style = style;
        self
    }

    /// Name the menu for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the menu is
    /// built, so closures declared earlier can open it.
    pub fn handle(mut self, handle: RadialMenuHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build it into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> RadialMenuHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// One item as built: its label box, its lit wedge and what picking it does.
struct Slot {
    node: NodeId,
    wedge: NodeId,
    enabled: bool,
    key: Option<char>,
    pick: Option<Pick>,
}

/// What a built menu's handlers and handle share.
struct RadialState {
    ring: NodeId,
    slots: Vec<Slot>,
    hole: f32,
    open: Cell<bool>,
    lit: Cell<Option<usize>>,
    /// Where the press that opened it went down, while it is held.
    sweep: Cell<Option<Vec2>>,
    /// Whether that press has moved [`RADIAL_SWEEP`] from where it went down.
    swept: Cell<bool>,
    /// The wedge a press inside the ring went down on.
    pressed: Cell<Option<usize>>,
    returns: Cell<Option<NodeId>>,
}

impl RadialState {
    fn open(&self, ev: &mut EventCx<'_>, at: Vec2, sweep: Option<Vec2>, keyboard: bool) {
        if self.open.get() {
            return;
        }
        ev.anchor_at(self.ring, at);
        ev.set_hidden(self.ring, false);
        self.open.set(true);
        self.returns.set(ev.focused().or(ev.node()));
        ev.request_focus(self.ring);
        self.sweep.set(sweep);
        self.swept.set(false);
        self.pressed.set(None);
        if sweep.is_some() {
            // The press that opened it is followed wherever it goes.
            ev.capture_pointer(self.ring);
        }
        let first = keyboard.then(|| self.step_from(None, 1)).flatten();
        self.light(ev, first);
    }

    fn close(&self, ev: &mut EventCx<'_>) {
        if !self.open.replace(false) {
            return;
        }
        self.light(ev, None);
        ev.set_hidden(self.ring, true);
        if self.sweep.take().is_some() {
            ev.release_pointer();
        }
        self.pressed.set(None);
        if let Some(back) = self.returns.take() {
            ev.request_focus(back);
        }
    }

    fn pick(&self, ev: &mut EventCx<'_>, i: usize) {
        if !self.slots[i].enabled {
            return;
        }
        self.close(ev);
        if let Some(pick) = &self.slots[i].pick {
            (pick.borrow_mut())(ev);
        }
    }

    /// Light item `i`, or none: its wedge shows and the focus goes to it.
    fn light(&self, ev: &mut EventCx<'_>, i: Option<usize>) {
        let i = i.filter(|&i| self.slots[i].enabled);
        let was = self.lit.replace(i);
        if was == i {
            return;
        }
        if let Some(w) = was {
            ev.set_hidden(self.slots[w].wedge, true);
        }
        match i {
            Some(i) => {
                ev.set_hidden(self.slots[i].wedge, false);
                ev.request_focus(self.slots[i].node);
            }
            None if self.open.get() => ev.request_focus(self.ring),
            None => {}
        }
    }

    /// The enabled item `by` steps round from `from`, wrapping; from none,
    /// the first (forward) or last.
    fn step_from(&self, from: Option<usize>, by: isize) -> Option<usize> {
        let n = self.slots.len() as isize;
        if n == 0 {
            return None;
        }
        let start = match from {
            Some(f) => f as isize,
            None if by > 0 => -1,
            None => n,
        };
        (1..=n)
            .map(|k| (start + by * k).rem_euclid(n) as usize)
            .find(|&i| self.slots[i].enabled)
    }

    /// The item in the direction of local point `at` from the ring's centre,
    /// `r` its radius, none over the hole.
    fn toward(&self, at: Vec2, r: f32) -> Option<usize> {
        let (dx, dy) = (at.x - r, at.y - r);
        if dx.hypot(dy) < self.hole {
            return None;
        }
        Some(wedge_at(dx, dy, self.slots.len()))
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        if ev.phase() == DispatchPhase::Capture || !self.open.get() {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        let Some(rect) = ev.rect_of(self.ring) else {
            return;
        };
        let r = rect.w * 0.5;
        let local = Vec2::new(p.x - rect.x, p.y - rect.y);
        let toward = self.toward(local, r);
        let inside = (local.x - r).hypot(local.y - r) <= r;
        match p.phase {
            PointerPhase::Move => {
                if let Some(from) = self.sweep.get()
                    && (from.x - p.x).hypot(from.y - p.y) > RADIAL_SWEEP
                {
                    self.swept.set(true);
                }
                // Swept, the direction counts however far out; resting, only
                // over the ring.
                let lit = if self.sweep.get().is_some() || inside {
                    toward
                } else {
                    None
                };
                self.light(ev, lit);
            }
            PointerPhase::Down
                if p.buttons.contains(PointerButtons::PRIMARY)
                    || p.buttons.contains(PointerButtons::SECONDARY) =>
            {
                ev.stop_propagation();
                if !inside || toward.is_none() {
                    self.close(ev);
                } else {
                    self.pressed.set(toward);
                    self.light(ev, toward);
                }
            }
            PointerPhase::Up => {
                ev.stop_propagation();
                if let Some(from) = self.sweep.take() {
                    ev.release_pointer();
                    let swept =
                        self.swept.get() || (from.x - p.x).hypot(from.y - p.y) > RADIAL_SWEEP;
                    if swept {
                        match toward {
                            Some(i) => self.pick(ev, i),
                            None => self.close(ev),
                        }
                    }
                    return;
                }
                let pressed = self.pressed.take();
                if let Some(i) = toward.filter(|&i| inside && pressed == Some(i)) {
                    self.pick(ev, i);
                }
            }
            _ => {}
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        if ev.dismissed() {
            self.close(ev);
            return;
        }
        if !self.open.get() {
            return;
        }
        let lit = self.lit.get();
        if let Some(ImeEvent::Commit { text }) = ev.ime() {
            let Some(c) = text.chars().next() else {
                return;
            };
            let c = c.to_lowercase().next().unwrap_or(c);
            let n = self.slots.len();
            let start = lit.map_or(0, |l| l + 1);
            let found = (0..n)
                .map(|k| (start + k) % n)
                .find(|&i| self.slots[i].enabled && self.slots[i].key == Some(c));
            ev.stop_propagation();
            if found.is_some() {
                self.light(ev, found);
            }
            return;
        }
        let Some(k) = ev.key().copied() else {
            return;
        };
        if !k.pressed {
            return;
        }
        let to = match k.key {
            Key::Right | Key::Down => self.step_from(lit, 1),
            Key::Left | Key::Up => self.step_from(lit, -1),
            Key::Tab if k.modifiers.shift => self.step_from(lit, -1),
            Key::Tab => self.step_from(lit, 1),
            Key::Home => self.step_from(None, 1),
            Key::End => self.step_from(None, -1),
            Key::Enter | Key::Space => {
                ev.stop_propagation();
                if let Some(i) = lit {
                    self.pick(ev, i);
                }
                return;
            }
            Key::Escape => {
                ev.stop_propagation();
                self.close(ev);
                return;
            }
            _ => return,
        };
        ev.stop_propagation();
        if to.is_some() {
            self.light(ev, to);
        }
    }
}

/// The wedge of `n` round a ring, clockwise from the top, that the direction
/// `(dx, dy)` (y down) points into.
fn wedge_at(dx: f32, dy: f32, n: usize) -> usize {
    let turn = (dx.atan2(-dy) / TAU).rem_euclid(1.0);
    ((turn * n as f32 + 0.5).floor() as usize) % n.max(1)
}

/// The point at `turn` clockwise from the top, `r` from `c`.
fn polar(c: Vec2, r: f32, turn: f32) -> Vec2 {
    let (s, k) = (turn * TAU).sin_cos();
    Vec2::new(c.x + r * s, c.y - r * k)
}

/// An arc round `c` at radius `r` from turn `a` to `b`, as cubics of a
/// quarter turn or less, after a line to its start (a move when `first`).
fn arc(cmds: &mut Vec<PathCmd>, c: Vec2, r: f32, (a, b): (f32, f32), first: bool) {
    let start = polar(c, r, a);
    let start = crate::Point::new(start.x, start.y);
    cmds.push(if first {
        PathCmd::MoveTo(start)
    } else {
        PathCmd::LineTo(start)
    });
    let pieces = ((b - a).abs() * 4.0).ceil().max(1.0) as usize;
    let step = (b - a) / pieces as f32;
    let k = 4.0 / 3.0 * (step * TAU / 4.0).tan() * r;
    let tangent = |t: f32| {
        let (s, c) = (t * TAU).sin_cos();
        Vec2::new(c, s)
    };
    for i in 0..pieces {
        let (t0, t1) = (a + step * i as f32, a + step * (i + 1) as f32);
        let (p0, p1) = (polar(c, r, t0), polar(c, r, t1));
        let (d0, d1) = (tangent(t0), tangent(t1));
        cmds.push(PathCmd::CubicTo(
            crate::Point::new(p0.x + d0.x * k, p0.y + d0.y * k),
            crate::Point::new(p1.x - d1.x * k, p1.y - d1.y * k),
            crate::Point::new(p1.x, p1.y),
        ));
    }
}

/// The outline of wedge `i` of `n` between radii `hole` and `r` round `c`,
/// `gap` wide strips trimmed from its sides; a whole ring when `n` is one.
fn wedge(cmds: &mut Vec<PathCmd>, c: Vec2, (hole, r): (f32, f32), i: usize, n: usize, gap: f32) {
    let span = 1.0 / n as f32;
    if n == 1 {
        arc(cmds, c, r, (0.0, 1.0), true);
        cmds.push(PathCmd::Close);
        if hole > 0.0 {
            arc(cmds, c, hole, (1.0, 0.0), true);
            cmds.push(PathCmd::Close);
        }
        return;
    }
    let mid = i as f32 * span;
    let trim = |radius: f32| {
        if radius <= 0.0 {
            0.0
        } else {
            (gap * 0.5 / radius / TAU).min(span * 0.25)
        }
    };
    let (to, ti) = (trim(r), trim(hole));
    arc(
        cmds,
        c,
        r,
        (mid - span * 0.5 + to, mid + span * 0.5 - to),
        true,
    );
    if hole > 0.0 {
        arc(
            cmds,
            c,
            hole,
            (mid + span * 0.5 - ti, mid - span * 0.5 + ti),
            false,
        );
    } else {
        cmds.push(PathCmd::LineTo(crate::Point::new(c.x, c.y)));
    }
    cmds.push(PathCmd::Close);
}

/// Whether `id` and everything inside it take no pointer, so the ring does.
fn pass_through(cx: &mut BuildCx<'_>, id: NodeId, at: Option<Vec2>) {
    if !cx.is_reactive() {
        return;
    }
    cx.structure(|s| {
        if let Some(at) = at {
            s.store.set_translate(id, at);
        }
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            s.store.set_hittable(n, false);
            stack.extend(s.store.arena().children(n));
        }
    });
}

impl Component for RadialMenu {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let held = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                align: Align::Stretch,
                size: self.size,
                ..FlexStyle::default()
            },
            |cx| {
                if let Some(content) = &self.content {
                    content(cx);
                }
            },
        );
        let parts = RadialParts::build(
            cx,
            held.id(),
            &self.items,
            &self.style,
            self.label.as_deref(),
        );
        cx.long_pressable(held, true);
        let p = parts.clone();
        cx.on_pointer(held, move |ev| p.pointer(ev));
        let p = parts.clone();
        cx.on_key(held, move |ev| p.key(ev));
        if let Some(handle) = self.handle.filter(|_| cx.is_reactive()) {
            cx.bind_control(handle.0, held.id(), parts.0);
        }
    }
}

/// A radial menu's ring, built inside the node a press on which opens it.
/// `Clone`: each clone is the same ring.
#[derive(Clone)]
pub struct RadialParts(Rc<RadialState>);

impl RadialParts {
    /// Builds a ring of `items` inside node `body`, anchored to it, hidden,
    /// looking as `style` says and named `label`. The node's handlers hand
    /// it their events; `body` should be long-pressable, so a long press
    /// opens it too.
    pub fn build(
        cx: &mut BuildCx<'_>,
        body: NodeId,
        items: &[RadialItem],
        style: &RadialMenuStyle,
        label: Option<&str>,
    ) -> RadialParts {
        let st = *style;
        let n = items.len().max(1);
        let d = st.radius * 2.0;
        let c = Vec2::new(st.radius, st.radius);
        let ring_r = st.radius - 0.5;
        let label_r = (st.radius + st.hole) * 0.5;
        let mut slots = Vec::with_capacity(items.len());
        let body = Handle::of(body);
        let panel = cx.inside(body, |cx| {
            cx.stack(
                StackStyle {
                    align: crate::Alignment2D::Center,
                    size: Sizing::fixed(d, d),
                    // Round, so its shadow is.
                    style: BoxStyle {
                        radius: st.radius,
                        ..BoxStyle::NONE
                    },
                    ..StackStyle::default()
                },
                |cx| {
                    // Every wedge, then each lit one over it, hidden.
                    let mut cmds = Vec::new();
                    for i in 0..n {
                        wedge(&mut cmds, c, (st.hole, ring_r), i, n, st.gap);
                    }
                    let all = cx.leaf(LeafStyle {
                        size: Sizing::fill(),
                        style: BoxStyle::NONE,
                    });
                    let stroke = Stroke::new(1.0, st.outline);
                    cx.path(all, cmds, Some(st.fill), Some(stroke), Vec2::new(d, d));
                    pass_through(cx, all.id(), None);
                    // The hole, a hub that closes the menu.
                    if st.hole > 0.0 {
                        let mut cmds = Vec::new();
                        arc(&mut cmds, c, st.hole - st.gap, (0.0, 1.0), true);
                        cmds.push(PathCmd::Close);
                        let hub = cx.leaf(LeafStyle {
                            size: Sizing::fill(),
                            style: BoxStyle::NONE,
                        });
                        cx.path(hub, cmds, Some(st.hub), Some(stroke), Vec2::new(d, d));
                        pass_through(cx, hub.id(), None);
                    }
                    let mut wedges = Vec::with_capacity(n);
                    for i in 0..items.len() {
                        let mut cmds = Vec::new();
                        wedge(&mut cmds, c, (st.hole, ring_r), i, n, st.gap);
                        let lit = cx.leaf(LeafStyle {
                            size: Sizing::fill(),
                            style: BoxStyle::NONE,
                        });
                        cx.path(lit, cmds, Some(st.highlight), None, Vec2::new(d, d));
                        cx.set_hidden(lit, true);
                        pass_through(cx, lit.id(), None);
                        wedges.push(lit.id());
                    }
                    for (i, item) in items.iter().enumerate() {
                        let at = polar(c, label_r, i as f32 / n as f32);
                        let offset = Vec2::new(at.x - c.x, at.y - c.y);
                        let node = cx.flex(
                            FlexStyle {
                                axis: Axis::Row,
                                align: Align::Center,
                                justify: Justify::Center,
                                size: Sizing::fixed(st.label_box.x, st.label_box.y),
                                ..FlexStyle::default()
                            },
                            |cx| {
                                let color = if item.enabled { st.text } else { st.quiet };
                                caption_leaf(cx, line(&item.label, st.font_size, color));
                            },
                        );
                        pass_through(cx, node.id(), Some(offset));
                        cx.focusable(node, item.enabled);
                        if !item.enabled && cx.is_reactive() {
                            cx.structure(|s| s.store.set_enabled(node.id(), false));
                        }
                        cx.semantics(
                            node,
                            Semantics::role(Role::MenuItem).with_label(item.label.clone()),
                        );
                        slots.push(Slot {
                            node: node.id(),
                            wedge: wedges[i],
                            enabled: item.enabled,
                            key: item
                                .label
                                .chars()
                                .next()
                                .map(|c| c.to_lowercase().next().unwrap_or(c)),
                            pick: item.pick.clone(),
                        });
                    }
                },
            )
        });
        let how = Anchoring {
            side: Side::Bottom,
            align: AnchorAlign::Center,
            gap: -st.radius,
            flip: false,
            fit: false,
            ..Anchoring::default()
        };
        cx.anchored(panel, body, how);
        if let Some(shadow) = st.shadow {
            cx.shadow(panel, shadow);
        }
        cx.light_dismiss(panel);
        cx.set_hidden(panel, true);
        cx.focusable(panel, true);
        let mut semantics = Semantics::role(Role::Menu);
        semantics.label = label.map(str::to_owned);
        cx.semantics(panel, semantics);
        let state = Rc::new(RadialState {
            ring: panel.id(),
            slots,
            hole: st.hole,
            open: Cell::new(false),
            lit: Cell::new(None),
            sweep: Cell::new(None),
            swept: Cell::new(false),
            pressed: Cell::new(None),
            returns: Cell::new(None),
        });
        let s = Rc::clone(&state);
        cx.on_pointer(panel, move |ev| s.pointer(ev));
        let s = Rc::clone(&state);
        cx.on_key(panel, move |ev| s.key(ev));
        RadialParts(state)
    }

    /// The ring's node.
    pub fn ring(&self) -> NodeId {
        self.0.ring
    }

    /// Whether the ring shows.
    pub fn is_open(&self) -> bool {
        self.0.open.get()
    }

    /// The item lit now, if any.
    pub fn lit(&self) -> Option<usize> {
        self.0.lit.get()
    }

    /// Opens the ring centred on window point `at`, its first item lit for
    /// the keyboard.
    pub fn open_at(&self, ev: &mut EventCx<'_>, at: Vec2) {
        self.0.open(ev, at, None, true);
    }

    /// Closes the ring.
    pub fn close(&self, ev: &mut EventCx<'_>) {
        self.0.close(ev);
    }

    /// The node's pointer event: one asking for a context menu (a secondary
    /// press, a long press) opens the ring there, following the press.
    pub fn pointer(&self, ev: &mut EventCx<'_>) {
        let s = &self.0;
        if ev.phase() == DispatchPhase::Capture || s.open.get() {
            return;
        }
        if let Some(at) = ev.context_menu() {
            ev.stop_propagation();
            s.open(ev, at, Some(at), false);
        }
    }

    /// The node's key event: one asking for a context menu (the menu key,
    /// Shift+F10) opens the ring below the node's start, its first item lit.
    pub fn key(&self, ev: &mut EventCx<'_>) {
        let s = &self.0;
        if s.open.get() {
            return;
        }
        if let Some(at) = ev.context_menu() {
            ev.stop_propagation();
            s.open(ev, at, None, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directions_fall_in_the_wedge_they_point_into() {
        // Four wedges: up, right, down, left.
        assert_eq!(wedge_at(0.0, -10.0, 4), 0);
        assert_eq!(wedge_at(10.0, 0.0, 4), 1);
        assert_eq!(wedge_at(0.0, 10.0, 4), 2);
        assert_eq!(wedge_at(-10.0, 0.0, 4), 3);
        // Just left of the top is still the first wedge, past its edge the last.
        assert_eq!(wedge_at(-1.0, -10.0, 4), 0);
        assert_eq!(wedge_at(-10.0, -9.0, 4), 3);
        assert_eq!(wedge_at(3.0, 7.0, 1), 0);
    }

    #[test]
    fn a_wedge_runs_round_its_outer_arc_and_back_round_the_hole() {
        let mut cmds = Vec::new();
        let c = Vec2::new(100.0, 100.0);
        wedge(&mut cmds, c, (30.0, 90.0), 1, 4, 0.0);
        let points: Vec<_> = cmds
            .iter()
            .filter_map(|c| match *c {
                PathCmd::MoveTo(p) | PathCmd::LineTo(p) | PathCmd::CubicTo(_, _, p) => Some(p),
                _ => None,
            })
            .collect();
        let near =
            |p: crate::Point, x: f32, y: f32| (p.x - x).abs() < 1e-3 && (p.y - y).abs() < 1e-3;
        // The right wedge spans an eighth either side of three o'clock.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        assert!(
            near(points[0], 100.0 + 90.0 * s, 100.0 - 90.0 * s),
            "{:?}",
            points[0]
        );
        assert!(near(points[1], 100.0 + 90.0 * s, 100.0 + 90.0 * s));
        assert!(near(points[2], 100.0 + 30.0 * s, 100.0 + 30.0 * s));
        assert!(near(points[3], 100.0 + 30.0 * s, 100.0 - 30.0 * s));
        assert!(matches!(cmds.last(), Some(PathCmd::Close)));
        // Every point of an arc's cubic stays on its circle at the ends.
        for p in &points[..2] {
            assert!(((p.x - 100.0).hypot(p.y - 100.0) - 90.0).abs() < 1e-3);
        }
    }
}
