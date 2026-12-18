//! Building a dock: its frame, each panel's host, and the splits and tab
//! groups of its tree.
//!
//! The frame is built once: a stack of the body, where the tree's structure
//! goes, under a layer for the drop hint and floating panels, beside a hidden
//! shelf where the panel hosts wait. The structure is built from the tree into
//! the body, again after each change of it ([`reconcile::rebuild`]); a tab
//! group moves the hosts of its panels in from wherever they are.
//!
//! [`reconcile::rebuild`]: super::reconcile::rebuild

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::press::{line, paragraph};
use crate::splitter::{OnSplit, SplitAt, SplitBar, SplitNodes, SplitterStyle, size_on};
use crate::{
    AbsoluteStyle, Align, Axis, BoxStyle, BuildCx, ColorToken, ControlHandle, Controls, DirtyClass,
    FlexStyle, Inset, Justify, LeafStyle, Length, NodeId, Sizing, StackStyle, StateValue,
};

use super::command::{DockParts, DockState, Frame, Skeleton, TabNodes, Zone};
use super::tree::{DockNode, DockTree, PanelKey};
use super::{DockHandle, DockStyle, OnDockChange, Titles, semantics};

/// Where a panel's content comes from, as the build reads it.
pub(super) enum Source<'a> {
    Build(&'a dyn Fn(&mut BuildCx<'_>)),
    Node(NodeId),
}

/// What a dock is built from.
pub(super) struct Spec<'a> {
    pub(super) tree: DockTree,
    pub(super) contents: Vec<(PanelKey, Source<'a>)>,
    pub(super) titles: Titles,
    pub(super) style: DockStyle,
    pub(super) on_change: Option<OnDockChange>,
}

/// A bar's thickness along its split.
pub(super) const SEAM: f32 = 4.0;

/// The least either side of a split shrinks to.
const MIN_PANE: f32 = 48.0;

/// A tab title's font size.
pub(super) const TAB_TEXT: f32 = 12.0;

/// The room around a tab's title, above its mark.
const TAB_PADDING: Inset = Inset {
    left: 12.0,
    top: 7.0,
    right: 12.0,
    bottom: 0.0,
};

/// The height of the mark under the selected tab.
const MARK: f32 = 2.0;

/// The drop hint's tint.
const HINT: crate::Rgba = ColorToken::Primary.alpha(0.22);

/// A floating panel's surround.
const FLOAT_BORDER: crate::Rgba = ColorToken::Outline.rgba();

/// A flex filling its parent, its children stretched across `axis`.
fn filled(axis: Axis) -> FlexStyle {
    FlexStyle {
        axis,
        gap: 0.0,
        padding: Inset::all(0.0),
        align: Align::Stretch,
        justify: Justify::Start,
        size: Sizing::fill(),
        style: BoxStyle::NONE,
    }
}

/// Builds the dock `spec` describes into `cx`, bound to `handle`.
pub(super) fn mount(cx: &mut BuildCx<'_>, spec: Spec<'_>, handle: DockHandle) {
    let rev = cx.state(StateValue::Int(0));
    let shown = cx.state(StateValue::Int(0));
    let hint_at = cx.state(StateValue::Int(-1));
    let mut titles = spec.titles;
    let mut hosts = Vec::with_capacity(spec.contents.len());
    let mut nodes = None;
    let root = cx.stack(
        StackStyle {
            size: spec.style.size,
            ..StackStyle::default()
        },
        |cx| {
            let shelf = cx.flex(filled(Axis::Column), |cx| {
                for (key, source) in &spec.contents {
                    let host = match source {
                        Source::Build(content) => {
                            cx.flex(filled(Axis::Column), |cx| content(cx)).id()
                        }
                        Source::Node(node) => {
                            adopt(cx, *node);
                            *node
                        }
                    };
                    if !titles.contains_key(key)
                        && let Some(label) = cx.store.semantics(host).and_then(|s| s.label.clone())
                    {
                        titles.insert(*key, label);
                    }
                    hosts.push((*key, host));
                }
            });
            cx.set_hidden(shelf, true);
            let body = cx.flex(filled(Axis::Column), |_| {});
            let mut hint = None;
            let layer = cx.absolute(
                AbsoluteStyle {
                    padding: Inset::all(0.0),
                    size: Sizing::fill(),
                    style: BoxStyle::NONE,
                },
                |cx| {
                    let leaf = cx.leaf(LeafStyle {
                        size: Sizing::fixed(0.0, 0.0),
                        style: BoxStyle::solid(HINT).with_radius(4.0),
                    });
                    cx.set_hidden(leaf, true);
                    cx.store.set_hittable(leaf.id(), false);
                    hint = Some(leaf.id());
                },
            );
            cx.store.set_hittable(layer.id(), false);
            nodes = Some((body.id(), layer.id(), hint.expect("built"), shelf.id()));
        },
    );
    cx.semantics(root, semantics::dock_container());
    let (body, layer, hint, shelf) = nodes.expect("the frame is built");
    let mut tree = spec.tree;
    let keys: Vec<PanelKey> = hosts.iter().map(|&(k, _)| k).collect();
    tree.fit(&keys);
    let parts = Rc::new(DockParts {
        me: handle,
        frame: Frame {
            body,
            layer,
            hint,
            shelf,
        },
        rev,
        shown,
        hint_at,
        revs: Cell::new(0),
        state: RefCell::new(DockState {
            tree,
            hosts,
            titles,
            style: spec.style,
            on_change: spec.on_change,
            skeleton: Skeleton::default(),
            retired: Vec::new(),
        }),
    });
    cx.bind_control(handle.id(), root.id(), Rc::clone(&parts));
    cx.structure(|s| {
        super::reconcile::rebuild(s, &parts);
        let id = handle.id();
        s.store.add_structure_hook(root.id(), [rev], move |s, _| {
            if let Some(parts) = s.states.control::<DockParts>(id) {
                super::reconcile::rebuild(s, &parts);
            }
        });
        s.store.add_structure_hook(root.id(), [shown], move |s, _| {
            if let Some(parts) = s.states.control::<DockParts>(id) {
                super::reconcile::show(s.store, &parts.state.borrow());
            }
        });
        s.store
            .add_structure_hook(root.id(), [hint_at], move |s, _| {
                if let Some(parts) = s.states.control::<DockParts>(id) {
                    super::reconcile::show_hint(s, &parts);
                }
            });
    });
}

/// Moves `node`, built already, to the end of `cx`'s current parent.
pub(super) fn adopt(cx: &mut BuildCx<'_>, node: NodeId) {
    let Some(parent) = cx.parent() else { return };
    if let Some(old) = cx.store.parent(node) {
        if old == parent {
            return;
        }
        cx.store.arena_detach(node);
        cx.store.mark_dirty(
            old,
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT,
        );
    }
    cx.store.arena_insert_before(parent, node, None);
}

/// Builds the structure of `state`'s tree into `cx`'s current parent.
pub(super) fn skeleton(cx: &mut BuildCx<'_>, state: &DockState, me: DockHandle) -> Skeleton {
    let mut out = Skeleton::default();
    let mut path = Vec::new();
    region(cx, &state.tree.root, &mut path, state, me, &mut out);
    out
}

/// Builds the floating panels of `state`'s tree into `cx`'s current parent,
/// the layer, each a group of its one panel at its rectangle.
pub(super) fn floats(cx: &mut BuildCx<'_>, state: &DockState, me: DockHandle, out: &mut Skeleton) {
    for float in &state.tree.floating {
        let r = float.rect;
        let host = cx.flex(
            FlexStyle {
                size: Sizing::fixed(r.w.max(MIN_PANE), r.h.max(MIN_PANE)),
                style: float_style(),
                ..filled(Axis::Column)
            },
            |cx| {
                group(cx, &[float.panel], 0, true, state, me, out, false);
            },
        );
        cx.store.set_placement(
            host.id(),
            crate::Placement::Absolute(crate::AbsoluteInsets {
                top: Some(crate::Span::dp(r.y)),
                start: Some(crate::Span::dp(r.x)),
                ..crate::AbsoluteInsets::NONE
            }),
        );
        cx.semantics(host, semantics::floating(&state.titles, float.panel));
    }
}

/// A floating panel's look: the page's background, rounded and outlined.
fn float_style() -> BoxStyle {
    let mut style = BoxStyle::solid(ColorToken::Background.rgba()).with_radius(6.0);
    style.border = viso_render::Border {
        width: 1.0,
        color: FLOAT_BORDER,
    };
    style
}

fn region(
    cx: &mut BuildCx<'_>,
    node: &DockNode,
    path: &mut Vec<bool>,
    state: &DockState,
    me: DockHandle,
    out: &mut Skeleton,
) {
    match node {
        DockNode::Split {
            axis,
            fraction,
            a,
            b,
        } => split(cx, *axis, *fraction, (a, b), path, state, me, out),
        DockNode::Tabs {
            panels,
            selected,
            strip,
        } => group(cx, panels, *selected, *strip, state, me, out, true),
    }
}

/// A split: its two sides with a bar between, the bar moving them live and
/// reporting the share it leaves the leading side.
#[allow(clippy::too_many_arguments)]
fn split(
    cx: &mut BuildCx<'_>,
    axis: Axis,
    fraction: f32,
    (a, b): (&DockNode, &DockNode),
    path: &mut Vec<bool>,
    state: &DockState,
    me: DockHandle,
    out: &mut Skeleton,
) {
    let mut nodes = None;
    let root = cx.flex(
        FlexStyle {
            axis,
            ..filled(axis)
        },
        |cx| {
            let lead = cx.flex(filled(Axis::Column), |cx| {
                path.push(false);
                region(cx, a, path, state, me, out);
                path.pop();
            });
            let bar = cx.leaf(LeafStyle {
                size: size_on(axis, Length::Fixed(SEAM), Length::fill()),
                style: state.style.seam,
            });
            let trail = cx.flex(filled(Axis::Column), |cx| {
                path.push(true);
                region(cx, b, path, state, me, out);
                path.pop();
            });
            nodes = Some((lead.id(), bar.id(), trail.id()));
        },
    );
    let (lead, bar, trail) = nodes.expect("the sides and the bar are built");
    let at = path.clone();
    let on_split: OnSplit = Rc::new(move |ev, split| {
        let Some(parts) = ev.control::<DockParts>(me.id()) else {
            return;
        };
        if let Some(slot) = parts.state.borrow_mut().tree.root.fraction_mut(&at) {
            *slot = split.value();
        }
        parts.report(ev);
    });
    SplitBar::attach(
        cx,
        SplitNodes {
            root: root.id(),
            lead,
            bar,
            trail,
        },
        &SplitterStyle {
            axis,
            size: Sizing::fill(),
            bar_size: SEAM,
            bar: state.style.seam,
            hover: BoxStyle::solid(ColorToken::Muted.rgba()),
            drag: BoxStyle::solid(ColorToken::Primary.rgba()),
        },
        "Resize",
        (MIN_PANE, MIN_PANE),
        SplitAt::Fraction(fraction.clamp(0.0, 1.0)),
        on_split,
    );
}

/// A tab group: its strip of tabs, when it shows one, over its panels, the
/// selected one shown. `dockable` groups are where a dragged tab may land.
#[allow(clippy::too_many_arguments)]
fn group(
    cx: &mut BuildCx<'_>,
    keys: &[PanelKey],
    selected: usize,
    strip: bool,
    state: &DockState,
    me: DockHandle,
    out: &mut Skeleton,
    dockable: bool,
) {
    let tabbed = strip || keys.len() > 1;
    let selected = selected.min(keys.len().saturating_sub(1));
    let mut strip_node = None;
    let node = cx.flex(filled(Axis::Column), |cx| {
        if tabbed {
            let row = cx.flex(
                FlexStyle {
                    axis: Axis::Row,
                    gap: 0.0,
                    padding: Inset {
                        left: 4.0,
                        top: 0.0,
                        right: 4.0,
                        bottom: 0.0,
                    },
                    align: Align::End,
                    justify: Justify::Start,
                    size: Sizing {
                        width: Length::fill(),
                        height: Length::Fit,
                    },
                    style: state.style.tab,
                },
                |cx| {
                    for &key in keys {
                        let nodes = tab(cx, key, state, me);
                        out.tabs.insert(key, nodes);
                    }
                },
            );
            cx.semantics(row, semantics::strip());
            strip_node = Some(row.id());
        }
        cx.flex(filled(Axis::Column), |cx| {
            for (i, &key) in keys.iter().enumerate() {
                if let Some(host) = state.host(key) {
                    adopt(cx, host);
                    cx.store.set_hidden(host, i != selected);
                    cx.store
                        .set_semantics(host, semantics::panel(&state.titles, key, tabbed));
                }
            }
        });
    });
    cx.semantics(
        node,
        semantics::tab_group(&state.titles, keys.first().copied(), tabbed),
    );
    if dockable {
        out.zones.push(Zone {
            node: node.id(),
            strip: strip_node,
            panels: keys.to_vec(),
        });
    }
}

/// A tab: its title over the mark that lights it while it is selected, and
/// the space the mark keeps while it is not.
fn tab(cx: &mut BuildCx<'_>, key: PanelKey, state: &DockState, me: DockHandle) -> TabNodes {
    let mut nodes = None;
    let tab = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            gap: 6.0,
            padding: TAB_PADDING,
            align: Align::Stretch,
            justify: Justify::Start,
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
            style: BoxStyle::NONE,
        },
        |cx| {
            let title = semantics::panel_label(&state.titles, key);
            let text = paragraph(cx, line(&title, TAB_TEXT, ColorToken::Muted.rgba())).id();
            let mark = Sizing {
                width: Length::fill(),
                height: Length::Fixed(MARK),
            };
            let lit = cx.leaf(LeafStyle {
                size: mark,
                style: BoxStyle::solid(ColorToken::Primary.rgba()).with_radius(1.0),
            });
            let unlit = cx.leaf(LeafStyle {
                size: mark,
                style: BoxStyle::NONE,
            });
            nodes = Some((text, lit.id(), unlit.id()));
        },
    );
    cx.focusable(tab, true);
    super::drag::wire_tab(cx, tab, key, me);
    let (text, lit, unlit) = nodes.expect("the tab is built");
    TabNodes {
        tab: tab.id(),
        text,
        lit,
        unlit,
    }
}

/// Whether `key` is the selected tab of its group.
pub(super) fn selected(tree: &DockTree, key: PanelKey) -> bool {
    group_of(&tree.root, key).is_some_and(|(panels, at)| panels.get(at) == Some(&key))
        || tree.floating.iter().any(|f| f.panel == key)
}

/// The panels of the group holding `key`, and which of them is selected.
pub(super) fn group_of(node: &DockNode, key: PanelKey) -> Option<(&[PanelKey], usize)> {
    match node {
        DockNode::Tabs {
            panels, selected, ..
        } => panels.contains(&key).then(|| {
            (
                panels.as_slice(),
                (*selected).min(panels.len().saturating_sub(1)),
            )
        }),
        DockNode::Split { a, b, .. } => group_of(a, key).or_else(|| group_of(b, key)),
    }
}
