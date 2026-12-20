//! Layers: nodes laid out over the whole surface, out of their parent's flow,
//! as a modal, a sheet or a toast is.
//!
//! A layer takes no room in its parent: the parent measures and places its
//! other children as if it were not there. The layer itself is laid out
//! against the surface the store was last laid out in, its own size requests
//! and margins resolved there as a root's are, and it paints in the top
//! layer over everything else. It still hangs where it was authored, so it
//! keeps its owner, its handlers and its place in the semantics tree, and
//! the transforms of its ancestors still move it. The table is cold: a store
//! with no layer pays one emptiness check where layout reads a node.
//!
//! A dialog layer traps the focus while it shows: it takes the focus into
//! itself and confines Tab to its subtree, and gives back the focus and scope
//! it took over when it lets go, so dialogs nest.
//!
//! A light-dismiss layer — a menu, a list, a popover — goes when a press
//! lands outside it: outside its own box, the boxes of the layers shown under
//! it (a submenu's), and its anchor's — unless it sits against a point of its
//! anchor, as a context menu does. The window delivers the dismissal to
//! the layer's key handler ([`EventCx::dismissed`]) before it routes the
//! press, which goes on to whatever it landed on.
//!
//! [`EventCx::dismissed`]: crate::context::EventCx::dismissed

use viso_render::Rect;

use crate::component::NodeStore;
use crate::input::{blur_node, focus_quietly};
use crate::layout::{self, Basis, Vec2};
use crate::node::NodeId;

/// The layers, and the one laid out now.
#[derive(Debug, Default)]
pub(crate) struct Layers {
    nodes: Vec<NodeId>,
    /// The layer whose own layout runs, which layout does not skip.
    laying: Option<u32>,
    /// The surface the layers were last laid out in.
    surface: Option<Rect>,
    /// The node whose box a layer that covers lays out over in place of the
    /// surface: the window's content, under its chrome.
    ground: Option<NodeId>,
    /// The focus traps the layers hold, the innermost last.
    traps: Vec<Trap>,
    /// The layers a press outside dismisses.
    light: Vec<NodeId>,
    /// The node each of those whose dismissal another hears in its stead
    /// tells: a view's popup, of its content.
    heard_by: Vec<(NodeId, NodeId)>,
}

/// A focus trap: the layer holding it, the focus and scope it took over, and
/// whether the focus goes back when the layer goes away.
#[derive(Debug, Clone, Copy)]
struct Trap {
    layer: NodeId,
    focus: Option<NodeId>,
    scope: Option<NodeId>,
    restore: bool,
}

/// Why a trap lets go: its layer hid, it stays shown, or it went away.
#[derive(Debug, Clone, Copy)]
enum Release {
    Hidden,
    Shown,
    Freed,
}

impl Layers {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
        self.laying = None;
        self.surface = None;
        self.ground = None;
        self.traps.clear();
        self.light.clear();
        self.heard_by.clear();
    }

    /// Forgets the slot `index`, freed or reused.
    pub(crate) fn forget(&mut self, index: u32) {
        if self.nodes.is_empty()
            && self.traps.is_empty()
            && self.light.is_empty()
            && self.heard_by.is_empty()
        {
            return;
        }
        self.nodes.retain(|n| n.index() != index);
        self.traps.retain(|t| t.layer.index() != index);
        self.light.retain(|n| n.index() != index);
        self.heard_by
            .retain(|(n, by)| n.index() != index && by.index() != index);
    }

    #[inline]
    pub(crate) fn holds(&self, index: u32) -> bool {
        self.nodes.iter().any(|n| n.index() == index)
    }
}

impl NodeStore {
    /// Makes node `id` a layer, laid out over the whole surface and painted
    /// in the top layer, or puts it back in its parent's flow.
    pub fn set_layer(&mut self, id: NodeId, layer: bool) {
        if !self.arena().is_live(id) || self.is_layer(id) == layer {
            return;
        }
        if layer {
            self.layers.nodes.push(id);
        } else {
            self.layers.forget(id.index());
        }
        self.set_overlay(id, layer);
        // The parent re-places its children without it, or with it again.
        self.shown_changed(id);
    }

    /// Whether node `id` is a layer.
    pub fn is_layer(&self, id: NodeId) -> bool {
        self.arena().is_live(id) && self.layers.holds(id.index())
    }

    /// Whether layout skips the slot `index`: a layer other than the one
    /// laid out now.
    #[inline]
    pub(crate) fn skips_layer(&self, index: u32) -> bool {
        self.layers.laying != Some(index) && self.layer_at(index)
    }

    /// Whether the slot `index` is a layer: every layer is an overlay, so
    /// only an overlay's slot is looked for among them.
    #[inline]
    fn layer_at(&self, index: u32) -> bool {
        !self.layers.nodes.is_empty() && self.overlay_at(index) && self.layers.holds(index)
    }

    /// Whether `id` is redone alone: a layer, which moves no sibling.
    pub(crate) fn redone_alone(&self, id: NodeId) -> bool {
        self.redone_alone_at(id.node_index())
    }

    /// [`redone_alone`](Self::redone_alone) by slot.
    #[inline]
    pub(crate) fn redone_alone_at(&self, index: crate::node::NodeIndex) -> bool {
        self.layer_at(index.get())
    }

    /// Lays out every layer under `root` over `surface`, outer layers first.
    pub(crate) fn lay_layers(&mut self, root: NodeId, surface: Rect, scratch: &mut Vec<u32>) {
        self.layers.surface = Some(surface);
        if self.layers.nodes.is_empty() {
            return;
        }
        let mut layers = core::mem::take(&mut self.layers.nodes);
        layers.retain(|&l| self.arena().is_live(l));
        layers.sort_by_key(|&l| self.depth_of(l));
        for &layer in &layers {
            if self.is_under(layer, root) {
                self.lay_layer(layer, surface, scratch);
            }
        }
        self.layers.nodes = layers;
    }

    /// Lays layers that cover over `ground`'s box rather than the whole
    /// surface: a window's content, under the chrome it draws, so a toast
    /// at the top sits below its caption. An anchored layer still lays out
    /// over the surface. `None` for the surface.
    pub fn set_layer_ground(&mut self, ground: Option<NodeId>) {
        if self.layers.ground != ground {
            self.layers.ground = ground;
            self.layers.surface = None;
        }
    }

    /// The box a covering layer lays out over within `surface`.
    fn ground(&self, surface: Rect) -> Rect {
        match self.layers.ground {
            Some(ground) if self.arena().is_live(ground) && !self.hidden(ground) => {
                let laid = self.bounds(ground);
                if laid.w > 0.0 && laid.h > 0.0 {
                    laid
                } else {
                    surface
                }
            }
            _ => surface,
        }
    }

    /// Lays out the layer `layer` over `surface`.
    pub(crate) fn lay_layer(&mut self, layer: NodeId, surface: Rect, scratch: &mut Vec<u32>) {
        let index = layer.index();
        let outer = self.layers.laying.replace(index);
        scratch.clear();
        layout::measure(self, index, scratch);
        let anchored = self.anchored_box(index, surface);
        // A node shown full screen covers the chrome too.
        let full = self.covers_surface(index);
        let ground = if anchored.is_some() || full {
            surface
        } else {
            self.ground(surface)
        };
        let bounds = match anchored {
            Some((_, laid)) => laid,
            None if full => surface,
            None => layout::root_box(self, index, ground),
        };
        let within = Vec2 {
            x: ground.w,
            y: ground.h,
        };
        scratch.clear();
        layout::layout_on(self, index, bounds, Basis::DEFINITE, within, scratch);
        // A layer put over its anchor by one of its nodes places that node
        // only now, the first time.
        let anchored = match anchored {
            Some((_, laid)) => match self.anchored_box(index, surface) {
                Some(again) if again.1 != laid => {
                    scratch.clear();
                    layout::layout_on(self, index, again.1, Basis::DEFINITE, within, scratch);
                    Some(again)
                }
                again => again,
            },
            None => None,
        };
        self.layers.laying = outer;
        let was = self.reach_in_parent(index as usize);
        self.rejoin_subtree(layer);
        self.lift_reach(layer, was);
        if let Some((placed, _)) = anchored {
            self.placed_anchored(layer, placed);
        }
    }

    /// Traps the focus in node `id`, or lets it go. Trapping takes the focus
    /// to the first focusable node under it, quietly, else to `id` itself,
    /// else off the node outside that holds it, and confines Tab to the
    /// subtree; letting go gives back the scope and, if the focus is still
    /// inside or nowhere, the focus it took over.
    pub fn trap_focus(&mut self, id: NodeId, trap: bool) {
        if trap {
            self.hold_trap(id, true);
        } else if let Some(at) = self.trap_at(id) {
            self.release_trap(at, Release::Hidden);
        }
    }

    /// Shows layer `id` and traps the focus in it, or hides it and lets the
    /// focus go back, as a dialog opens and closes.
    pub fn show_dialog(&mut self, id: NodeId, open: bool) {
        self.set_hidden(id, !open);
        self.trap_focus(id, open);
    }

    /// Confines Tab to node `id`'s subtree while `trap` holds, as
    /// [`trap_focus`](Self::trap_focus) does, for a scope that stays shown
    /// when it lets go: the focus stays where it is then. `restore` says
    /// whether the focus goes back to where it was before when `id` goes
    /// away.
    pub fn scope_focus(&mut self, id: NodeId, trap: bool, restore: bool) {
        match (trap, self.trap_at(id)) {
            (true, Some(at)) => self.layers.traps[at].restore = restore,
            (true, None) => self.hold_trap(id, restore),
            (false, Some(at)) => self.release_trap(at, Release::Shown),
            (false, None) => {}
        }
    }

    /// Lets go the trap node `id` holds as it goes away, the focus going back
    /// as the trap asks.
    pub(crate) fn release_trap_of_freed(&mut self, id: NodeId) {
        if let Some(at) = self.trap_at(id) {
            self.release_trap(at, Release::Freed);
        }
    }

    /// Where the trap node `id` holds sits among the traps.
    fn trap_at(&self, id: NodeId) -> Option<usize> {
        self.layers.traps.iter().position(|t| t.layer == id)
    }

    /// Takes a trap in node `id`, unless it holds one.
    fn hold_trap(&mut self, id: NodeId, restore: bool) {
        if self.trap_at(id).is_some() || !self.arena().is_live(id) {
            return;
        }
        self.layers.traps.push(Trap {
            layer: id,
            focus: self.focused(),
            scope: self.focus_scope(),
            restore,
        });
        self.set_focus_scope(Some(id));
        let inside = self.focused().is_some_and(|f| self.is_under(f, id));
        if !inside {
            match self
                .first_focusable(id)
                .or_else(|| self.focusable(id).then_some(id))
            {
                Some(node) => {
                    focus_quietly(self, node);
                }
                None => {
                    if let Some(focused) = self.focused() {
                        blur_node(self, focused);
                    }
                }
            }
        }
    }

    /// Lets go the trap at `at`, giving back the scope it took over and, as
    /// `why` asks, the focus.
    fn release_trap(&mut self, at: usize, why: Release) {
        let trap = self.layers.traps.remove(at);
        let id = trap.layer;
        // A trap taken inside this one now gives back what this one
        // took over, not a node of the layer let go.
        if let Some(&inner) = self.layers.traps.get(at) {
            let focus = inner
                .focus
                .filter(|&f| self.arena().is_live(f) && !self.is_under(f, id))
                .or(trap.focus);
            self.layers.traps[at] = Trap {
                focus,
                scope: trap.scope,
                ..inner
            };
            return;
        }
        let scope = trap.scope.filter(|&n| self.arena().is_live(n));
        self.set_focus_scope(scope);
        let inside = self.focused().is_some_and(|f| self.is_under(f, id));
        let stray = match why {
            Release::Hidden => inside || self.focused().is_none_or(|f| !self.arena().is_live(f)),
            Release::Shown => false,
            Release::Freed => inside,
        };
        if !stray {
            return;
        }
        // A node going away with the layer is no place to give it back to.
        let back = match why {
            Release::Freed => trap.restore && trap.focus.is_some_and(|n| !self.is_under(n, id)),
            Release::Hidden | Release::Shown => true,
        };
        match trap.focus {
            Some(node) if back && focus_quietly(self, node) => {}
            _ => {
                if let Some(focused) = self.focused() {
                    blur_node(self, focused);
                }
            }
        }
    }

    /// Makes layer `id` go when a press lands outside it, or stay.
    pub fn set_light_dismiss(&mut self, id: NodeId, light: bool) {
        let at = self.layers.light.iter().position(|&n| n == id);
        match (light, at) {
            (true, None) if self.arena().is_live(id) => self.layers.light.push(id),
            (false, Some(at)) => {
                self.layers.light.swap_remove(at);
            }
            _ => {}
        }
    }

    /// Makes `by`'s key handler hear the dismissal of layer `id` in place of
    /// its own, or, `None`, its own again.
    pub fn set_dismiss_to(&mut self, id: NodeId, by: Option<NodeId>) {
        self.layers.heard_by.retain(|&(n, _)| n != id);
        if let Some(by) = by
            && self.arena().is_live(id)
        {
            self.layers.heard_by.push((id, by));
        }
    }

    /// The node whose key handler hears the dismissal of layer `id`: the one
    /// [`set_dismiss_to`](Self::set_dismiss_to) named, else the layer.
    pub fn dismiss_target(&self, id: NodeId) -> NodeId {
        self.layers
            .heard_by
            .iter()
            .find(|&&(n, _)| n == id)
            .map_or(id, |&(_, by)| by)
    }

    /// The shown light-dismiss layers a press at window point `(x, y)` lands
    /// outside of, outermost first.
    pub fn dismissed_by_press(&self, x: f32, y: f32) -> Vec<NodeId> {
        if self.layers.light.is_empty() {
            return Vec::new();
        }
        let contains = |id: NodeId| {
            let r = self.world(id);
            r.x <= x && x < r.x + r.w && r.y <= y && y < r.y + r.h
        };
        let shown = |id: NodeId| self.arena().is_live(id) && !self.hidden(id);
        let mut out: Vec<NodeId> = self
            .layers
            .light
            .iter()
            .copied()
            .filter(|&layer| shown(layer))
            .filter(|&layer| {
                let inside = contains(layer)
                    || self.anchor_of(layer).is_some_and(|(anchor, _)| {
                        self.arena().is_live(anchor)
                            && !self.anchored_at_point(layer)
                            && contains(anchor)
                    })
                    || self.layers.nodes.iter().any(|&other| {
                        other != layer
                            && shown(other)
                            && self.is_under(other, layer)
                            && contains(other)
                    });
                !inside
            })
            .collect();
        out.sort_by_key(|&l| self.depth_of(l));
        out
    }

    /// The shown light-dismiss layer Escape dismisses when nothing took it:
    /// the innermost.
    pub fn dismissed_by_escape(&self) -> Option<NodeId> {
        self.layers
            .light
            .iter()
            .copied()
            .filter(|&l| self.arena().is_live(l) && !self.hidden(l))
            .max_by_key(|&l| self.depth_of(l))
    }

    /// Whether node `id` traps the focus.
    pub fn traps_focus(&self, id: NodeId) -> bool {
        self.layers.traps.iter().any(|t| t.layer == id)
    }

    /// The first focusable, enabled, shown node under `root`, in tree order.
    fn first_focusable(&self, root: NodeId) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self.arena().children(root).collect();
        stack.reverse();
        while let Some(node) = stack.pop() {
            if !self.enabled(node) || self.hidden(node) {
                continue;
            }
            if self.focusable(node) {
                return Some(node);
            }
            let start = stack.len();
            stack.extend(self.arena().children(node));
            stack[start..].reverse();
        }
        None
    }

    /// The surface the layers were last laid out in.
    pub(crate) fn layer_surface(&self) -> Option<Rect> {
        self.layers.surface
    }

    /// Whether `id` lies at or below `root`.
    pub(crate) fn is_under(&self, id: NodeId, root: NodeId) -> bool {
        let stop = root.node_index();
        let mut at = id.node_index();
        while !at.is_none() {
            if at == stop {
                return true;
            }
            at = self.arena().parent_of(at);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use viso_render::Rect;

    use crate::component::{BuildCx, FlexStyle, LeafStyle, NodeStore};
    use crate::layout::{Axis, Length, Sizing};

    const SURFACE: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    };

    #[test]
    fn a_layer_covers_the_surface_and_takes_no_room_in_its_parent() {
        let mut store = NodeStore::new();
        let (mut panel, mut layer, mut after, mut inner) = (None, None, None, None);
        let root = {
            let mut cx = BuildCx::new(&mut store);
            let column = FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            };
            cx.flex(column, |cx| {
                let small = FlexStyle {
                    axis: Axis::Column,
                    size: Sizing::fixed(100.0, 50.0),
                    ..FlexStyle::default()
                };
                panel = Some(
                    cx.flex(small, |cx| {
                        let cover = FlexStyle {
                            axis: Axis::Column,
                            size: Sizing::fill(),
                            ..FlexStyle::default()
                        };
                        layer = Some(
                            cx.flex(cover, |cx| {
                                let leaf = LeafStyle {
                                    size: Sizing::fixed(40.0, 30.0),
                                    ..LeafStyle::default()
                                };
                                inner = Some(cx.leaf(leaf).id());
                            })
                            .id(),
                        );
                    })
                    .id(),
                );
                let leaf = LeafStyle {
                    size: Sizing::fixed(10.0, 20.0),
                    ..LeafStyle::default()
                };
                after = Some(cx.leaf(leaf).id());
            })
            .id()
        };
        let (layer, after, inner) = (layer.unwrap(), after.unwrap(), inner.unwrap());
        store.set_layer(layer, true);
        assert!(store.is_layer(layer) && store.is_overlay(layer));
        store.layout(root, SURFACE, &mut Vec::new());
        assert_eq!(store.bounds(layer), SURFACE, "over the whole surface");
        assert_eq!(store.bounds(inner).h, 30.0);
        assert_eq!(store.bounds(after).y, 50.0, "the panel kept its own size");

        // A change inside the layer, and the layer's own, relayout alone.
        store.clear_dirty();
        let bigger = Sizing::fixed(40.0, 60.0);
        store.set_fixed_size(inner, bigger);
        let (mut scratch, mut roots) = (Vec::new(), Vec::new());
        store.relayout_dirty(root, SURFACE, &mut scratch, &mut roots);
        assert_eq!(store.bounds(inner).h, 60.0);
        assert_eq!(store.bounds(layer), SURFACE);

        // A new surface moves the layer with it.
        let wide = Rect {
            w: 800.0,
            ..SURFACE
        };
        store.relayout_dirty(root, wide, &mut scratch, &mut roots);
        assert_eq!(store.bounds(layer), wide);

        store.set_layer(layer, false);
        store.layout(root, SURFACE, &mut Vec::new());
        assert_eq!(store.bounds(layer).w, 100.0, "back in the panel's flow");
        let _ = panel;
    }

    #[test]
    fn a_layer_takes_no_room_when_its_parent_is_remeasured() {
        // A column sized to its content: a field, then a layer anchored
        // nowhere, as a drop-down's list hangs under its field.
        let mut store = NodeStore::new();
        let (mut field, mut layer, mut row) = (None, None, None);
        let root = {
            let mut cx = BuildCx::new(&mut store);
            let page = FlexStyle {
                axis: Axis::Column,
                ..FlexStyle::default()
            };
            cx.flex(page, |cx| {
                let wrapper = FlexStyle {
                    axis: Axis::Column,
                    gap: 8.0,
                    size: Sizing {
                        width: Length::Fit,
                        height: Length::Fit,
                    },
                    ..FlexStyle::default()
                };
                cx.flex(wrapper, |cx| {
                    let leaf = LeafStyle {
                        size: Sizing::fixed(100.0, 20.0),
                        ..LeafStyle::default()
                    };
                    field = Some(cx.leaf(leaf).id());
                    let list = FlexStyle {
                        axis: Axis::Column,
                        ..FlexStyle::default()
                    };
                    layer = Some(
                        cx.flex(list, |cx| {
                            let leaf = LeafStyle {
                                size: Sizing::fixed(100.0, 120.0),
                                ..LeafStyle::default()
                            };
                            cx.leaf(leaf);
                        })
                        .id(),
                    );
                });
                let leaf = LeafStyle {
                    size: Sizing::fixed(100.0, 20.0),
                    ..LeafStyle::default()
                };
                row = Some(cx.leaf(leaf).id());
            })
            .id()
        };
        let (field, layer, row) = (field.unwrap(), layer.unwrap(), row.unwrap());
        store.set_layer(layer, true);
        store.layout(root, SURFACE, &mut Vec::new());
        assert_eq!(
            store.bounds(row).y,
            20.0,
            "no room, and no gap, for the layer"
        );
        let laid = store.bounds(layer);

        // The field grows: its column is remeasured with the layer settled.
        store.clear_dirty();
        store.set_fixed_size(field, Sizing::fixed(100.0, 30.0));
        let (mut scratch, mut roots) = (Vec::new(), Vec::new());
        store.relayout_dirty(root, SURFACE, &mut scratch, &mut roots);
        assert_eq!(store.bounds(row).y, 30.0, "still none");
        assert_eq!(store.bounds(layer), laid, "the layer kept its own box");
    }

    #[test]
    fn a_covering_layer_lays_out_over_its_ground_under_the_chrome() {
        let mut store = NodeStore::new();
        let (mut body, mut layer) = (None, None);
        let root = {
            let mut cx = BuildCx::new(&mut store);
            let column = FlexStyle {
                axis: Axis::Column,
                size: Sizing::fill(),
                ..FlexStyle::default()
            };
            cx.flex(column, |cx| {
                cx.leaf(LeafStyle {
                    size: Sizing::fixed(100.0, 40.0),
                    ..LeafStyle::default()
                });
                body = Some(
                    cx.flex(column, |cx| {
                        layer = Some(cx.flex(column, |_| {}).id());
                    })
                    .id(),
                );
            })
            .id()
        };
        let (body, layer) = (body.unwrap(), layer.unwrap());
        store.set_layer(layer, true);
        store.layout(root, SURFACE, &mut Vec::new());
        assert_eq!(store.bounds(layer), SURFACE, "no ground: the surface");
        store.set_layer_ground(Some(body));
        store.layout(root, SURFACE, &mut Vec::new());
        assert_eq!(store.bounds(body).y, 40.0);
        assert_eq!(store.bounds(layer), store.bounds(body), "under the bar");
    }

    #[test]
    fn nested_traps_hand_the_focus_back_in_turn() {
        let mut store = NodeStore::new();
        let ids = core::cell::RefCell::new(Vec::new());
        let leaf = |cx: &mut BuildCx<'_>| {
            let id = cx.leaf(LeafStyle::default()).id();
            ids.borrow_mut().push(id);
        };
        let root = {
            let mut cx = BuildCx::new(&mut store);
            cx.flex(FlexStyle::default(), |cx| {
                leaf(cx);
                let outer = cx.flex(FlexStyle::default(), |cx| {
                    leaf(cx);
                    let inner = cx.flex(FlexStyle::default(), leaf).id();
                    ids.borrow_mut().push(inner);
                });
                ids.borrow_mut().push(outer.id());
            })
            .id()
        };
        let ids = ids.into_inner();
        let (button, field, inner_field, inner, outer) = (ids[0], ids[1], ids[2], ids[3], ids[4]);
        for id in [button, field, inner_field] {
            store.set_focusable(id, true);
        }
        store.set_focused(Some(button));
        store.trap_focus(outer, true);
        assert_eq!(store.focused(), Some(field));
        store.trap_focus(inner, true);
        assert_eq!(
            (store.focused(), store.focus_scope()),
            (Some(inner_field), Some(inner))
        );
        store.trap_focus(inner, false);
        assert_eq!(
            (store.focused(), store.focus_scope()),
            (Some(field), Some(outer))
        );

        // The outer let go first: the inner, closed after, gives back what
        // the outer took over.
        store.trap_focus(inner, true);
        store.trap_focus(outer, false);
        assert!(store.traps_focus(inner) && !store.traps_focus(outer));
        store.trap_focus(inner, false);
        assert_eq!((store.focused(), store.focus_scope()), (Some(button), None));
        let _ = root;
    }
}
