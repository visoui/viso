//! A toolbar whose tools give way by priority — a row of commands that, short
//! of room, folds its least important ones into a "more" list at its end.
//!
//! Each [`ToolbarItem`] has a priority (higher stays longer; ties fold the
//! later first). While the row holds every tool, all show and the more
//! button does not. Narrower, the tools fold in priority order until the
//! rest and the more button fit, and the more button opens a list of what
//! folded, in the toolbar's order, below its end; picking one runs it.
//! Widening brings them back. A tool's natural width is read once it has
//! been laid out, so a toolbar fits itself from the frame after the one that
//! first shows it or changes its width; the row clips what overflows
//! meanwhile.
//!
//! Each tool is a flat button: a click, Enter or Space runs it, a disabled
//! one dims and runs nothing. The more list closes on a pick, a press outside
//! it, or Escape, the focus back on the more button. Semantics: the toolbar
//! is a group named by its label, each tool a `button`, the more button a
//! `button` announcing whether its list is expanded, the list a `menu` of
//! `menuitem`s. The widgets' `Toolbar` and the view's `Toolbar` node both
//! build it.
//!
//! Invalidation: a new width that folds or unfolds a tool shows and hides
//! nodes (`LAYOUT`); one that changes nothing writes one cell.
//!
//! ```
//! use viso_ui::toolbar::{toolbar, toolbar_item};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let bar = toolbar()
//!     .label("Formatting")
//!     .item(toolbar_item("Bold").priority(2).on_press(|_ev| {}))
//!     .item(toolbar_item("Italic").on_press(|_ev| {}));
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! bar.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_schema::glyph::Glyph;

use crate::anchored::{AnchorAlign, Anchoring, Side};
use crate::glyphs::glyph;
use crate::notice::{Notice, NoticeKinds};
use crate::press::{caption_leaf, line, pressed_key};
use crate::{
    Access, Align, Axis, BoxStyle, BuildCx, ColorToken, Component, Controls, DispatchPhase,
    EventCx, FlexStyle, Handle, Inset, InteractionStyle, Justify, Key, Length, NodeId,
    PointerButtons, PointerPhase, Rgba, Role, SemanticState, Semantics, Shadow, Sizing, StateValue,
};

type Run = Rc<RefCell<dyn FnMut(&mut EventCx<'_>)>>;

/// The built toolbar's state and its list's panel, which the more button's
/// toggle reads once both exist.
type Built = Rc<RefCell<Option<(Rc<ToolbarState>, NodeId)>>>;

/// One tool of a toolbar. Construct one with [`toolbar_item`].
pub struct ToolbarItem {
    label: String,
    priority: i32,
    enabled: bool,
    run: Option<Run>,
}

/// A tool labelled `label`, of priority 0.
pub fn toolbar_item(label: impl Into<String>) -> ToolbarItem {
    ToolbarItem {
        label: label.into(),
        priority: 0,
        enabled: true,
        run: None,
    }
}

impl ToolbarItem {
    /// How long it stays when room runs short: higher stays longer.
    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Dim it and let it run nothing.
    pub fn disabled(mut self) -> Self {
        self.enabled = false;
        self
    }

    /// Run `f` when it is clicked or picked from the more list.
    pub fn on_press(mut self, f: impl FnMut(&mut EventCx<'_>) + 'static) -> Self {
        self.run = Some(Rc::new(RefCell::new(f)));
        self
    }
}

/// How a toolbar looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarStyle {
    pub gap: f32,
    pub padding: Inset,
    pub height: f32,
    pub font_size: f32,
    pub text: Rgba,
    /// The bar's own box.
    pub bar: BoxStyle,
    pub hover: BoxStyle,
    pub pressed: BoxStyle,
    /// A disabled tool's opacity.
    pub disabled: f32,
    /// The more button's width.
    pub more_width: f32,
    /// The more list's panel.
    pub panel: BoxStyle,
}

impl Default for ToolbarStyle {
    fn default() -> Self {
        ToolbarStyle {
            gap: 4.0,
            padding: Inset::all(4.0),
            height: 32.0,
            font_size: 14.0,
            text: ColorToken::OnSurface.rgba(),
            bar: BoxStyle::NONE,
            hover: BoxStyle::solid(ColorToken::Foreground.alpha(0.08)).with_radius(6.0),
            pressed: BoxStyle::solid(ColorToken::Foreground.alpha(0.16)).with_radius(6.0),
            disabled: 0.4,
            more_width: 32.0,
            panel: BoxStyle::solid(ColorToken::Surface.rgba()).with_radius(8.0),
        }
    }
}

crate::control_handle! {
    /// Reads a built toolbar: `Copy`, an id alone.
    pub struct ToolbarHandle;
}

impl ToolbarHandle {
    /// Which tools have folded into the more list, by index.
    pub fn folded(self, cx: &impl Controls) -> Vec<usize> {
        cx.control::<ToolbarState>(self.0)
            .map(|t| {
                t.folded
                    .borrow()
                    .iter()
                    .enumerate()
                    .filter(|f| *f.1)
                    .map(|f| f.0)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A row of tools that give way by priority. Construct one with [`toolbar`].
pub struct Toolbar {
    items: Vec<ToolbarItem>,
    style: ToolbarStyle,
    label: String,
    more_label: String,
    size: Sizing,
    handle: Option<ToolbarHandle>,
}

/// A toolbar with no tools yet, as wide as its room.
pub fn toolbar() -> Toolbar {
    Toolbar {
        items: Vec::new(),
        style: ToolbarStyle::default(),
        label: "Toolbar".into(),
        more_label: "More".into(),
        size: Sizing {
            width: Length::fill(),
            height: Length::Fit,
        },
        handle: None,
    }
}

impl Toolbar {
    /// Add `item` after the tools before it.
    pub fn item(mut self, item: ToolbarItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = ToolbarItem>) -> Self {
        self.items.extend(items);
        self
    }

    pub fn style(mut self, style: ToolbarStyle) -> Self {
        self.style = style;
        self
    }

    /// Name it for assistive technology.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Name the more button for assistive technology (default "More").
    pub fn more_label(mut self, label: impl Into<String>) -> Self {
        self.more_label = label.into();
        self
    }

    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the toolbar is
    /// built.
    pub fn handle(mut self, handle: ToolbarHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build it into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> ToolbarHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        self.build_parts(cx);
        handle
    }
}

/// Which of the tools `widths` wide, `gap` apart, fold to fit `room`, the
/// more button taking `more` and a gap once any does: the lowest
/// `priorities` first, the later of a tie first.
pub fn give_way(widths: &[f32], priorities: &[i32], room: f32, gap: f32, more: f32) -> Vec<bool> {
    let n = widths.len();
    let mut folded = vec![false; n];
    let row = |kept: &[bool]| {
        let (sum, count) = widths
            .iter()
            .zip(kept)
            .filter(|(_, folded)| !**folded)
            .fold((0.0f32, 0usize), |(s, c), (w, _)| (s + w, c + 1));
        sum + gap * count.saturating_sub(1) as f32
    };
    if row(&folded) <= room + 0.01 {
        return folded;
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| priorities[a].cmp(&priorities[b]).then(b.cmp(&a)));
    let room = room - more - gap;
    for i in order {
        folded[i] = true;
        if row(&folded) <= room + 0.01 {
            break;
        }
    }
    folded
}

/// One built tool and its row in the more list.
struct Tool {
    node: NodeId,
    row: NodeId,
    priority: i32,
}

/// What a built toolbar's handlers, hook and handle share.
struct ToolbarState {
    tools: Vec<Tool>,
    more: NodeId,
    gap: f32,
    padding: f32,
    more_width: f32,
    /// Each tool's natural width, once laid out.
    widths: RefCell<Vec<f32>>,
    folded: RefCell<Vec<bool>>,
}

impl ToolbarState {
    /// Fold and unfold the tools for a bar `width` wide.
    fn fit(&self, store: &mut crate::NodeStore, width: f32) {
        let mut widths = self.widths.borrow_mut();
        let mut folded = self.folded.borrow_mut();
        for (i, t) in self.tools.iter().enumerate() {
            let w = store.measured_main(t.node, Axis::Row);
            if !folded[i] && w > 0.0 {
                widths[i] = w;
            }
        }
        let priorities: Vec<i32> = self.tools.iter().map(|t| t.priority).collect();
        let now = give_way(
            &widths,
            &priorities,
            width - self.padding,
            self.gap,
            // The spacer before the more button takes a gap too.
            self.more_width + self.gap,
        );
        if now == *folded {
            return;
        }
        for (i, t) in self.tools.iter().enumerate() {
            store.set_hidden(t.node, now[i]);
            store.set_hidden(t.row, !now[i]);
        }
        store.set_hidden(self.more, !now.contains(&true));
        *folded = now;
    }

    /// The first folded tool's row that runs, which a keyboard opening
    /// focuses.
    fn first_row(&self, enabled: &[bool]) -> Option<NodeId> {
        let folded = self.folded.borrow();
        self.tools
            .iter()
            .zip(folded.iter().zip(enabled))
            .find(|(_, (folded, enabled))| **folded && **enabled)
            .map(|(t, _)| t.row)
    }
}

/// A flat button running `run`, its caption `text`, or three dots when
/// `dots` (`text` its name then).
fn tool(
    cx: &mut BuildCx<'_>,
    st: &ToolbarStyle,
    (text, dots): (&str, bool),
    enabled: bool,
    role: Role,
    run: Option<Run>,
) -> Handle {
    let pressed = cx.state(StateValue::Bool(false));
    let node = cx.flex(
        FlexStyle {
            axis: Axis::Row,
            padding: Inset {
                left: if dots { 0.0 } else { 10.0 },
                right: if dots { 0.0 } else { 10.0 },
                top: 0.0,
                bottom: 0.0,
            },
            align: Align::Center,
            justify: Justify::Center,
            size: Sizing {
                width: if dots {
                    Length::Fixed(st.more_width)
                } else {
                    Length::Fit
                },
                height: Length::Fixed(st.height),
            },
            ..FlexStyle::default()
        },
        |cx| {
            if dots {
                glyph(cx, Glyph::More, st.text);
            } else {
                caption_leaf(cx, line(text, st.font_size, st.text));
            }
        },
    );
    if !enabled {
        if cx.is_reactive() {
            let id = node.id();
            let dim = st.disabled;
            cx.structure(|s| {
                s.store.set_enabled(id, false);
                s.store.set_opacity(id, dim);
            });
        }
    } else {
        cx.interaction_style(
            node,
            InteractionStyle {
                resting: BoxStyle::NONE,
                hover: st.hover,
                pressed: st.pressed,
                pressed_cell: Some(pressed),
                hover_cell: None,
            },
        );
    }
    cx.focusable(node, enabled);
    cx.semantics(node, Semantics::role(role).with_label(text.to_owned()));
    let fire = move |ev: &mut EventCx<'_>| {
        if let Some(run) = &run {
            (run.borrow_mut())(ev);
        }
    };
    let click = fire.clone();
    cx.on_pointer(node, move |ev| {
        if ev.phase() == DispatchPhase::Capture || !enabled {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        match p.phase {
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                ev.set(pressed, StateValue::Bool(true));
            }
            PointerPhase::Up if ev.get(pressed) == Some(StateValue::Bool(true)) => {
                ev.set(pressed, StateValue::Bool(false));
                ev.stop_propagation();
                click(ev);
            }
            PointerPhase::Leave => {
                ev.set(pressed, StateValue::Bool(false));
            }
            _ => {}
        }
    });
    cx.on_key(node, move |ev| {
        if !enabled {
            return;
        }
        let activates = ev.access() == Some(Access::Key)
            || ev.key().is_some_and(|k| {
                k.pressed && !k.repeat && matches!(k.key, Key::Enter | Key::Space)
            });
        if activates {
            ev.stop_propagation();
            fire(ev);
        }
    });
    node
}

impl Component for Toolbar {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl Toolbar {
    /// Builds the toolbar, returning its row.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> NodeId {
        let st = self.style;
        let open = cx.state(StateValue::Bool(false));
        let shared: Built = Rc::default();
        let enabled: Rc<[bool]> = self.items.iter().map(|i| i.enabled).collect();
        let shut = move |ev: &mut EventCx<'_>, panel: NodeId, more: NodeId| {
            ev.set_hidden(panel, true);
            ev.set(open, StateValue::Bool(false));
            ev.request_focus(more);
        };
        let mut nodes = Vec::with_capacity(self.items.len());
        let mut built = None;
        let bar = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: st.gap,
                padding: st.padding,
                align: Align::Center,
                size: self.size,
                style: st.bar,
                ..FlexStyle::default()
            },
            |cx| {
                for item in &self.items {
                    let run = item.run.clone();
                    nodes.push(
                        tool(
                            cx,
                            &st,
                            (&item.label, false),
                            item.enabled,
                            Role::Button,
                            run,
                        )
                        .id(),
                    );
                }
                // What pushes the more button to the bar's end.
                cx.leaf(crate::LeafStyle {
                    size: Sizing {
                        width: Length::fill(),
                        height: Length::Fixed(0.0),
                    },
                    style: BoxStyle::NONE,
                });
                let toggle: Run = {
                    let (shared, enabled) = (Rc::clone(&shared), Rc::clone(&enabled));
                    Rc::new(RefCell::new(move |ev: &mut EventCx<'_>| {
                        let Some((state, panel)) = shared.borrow().clone() else {
                            return;
                        };
                        if ev.get(open) == Some(StateValue::Bool(true)) {
                            shut(ev, panel, state.more);
                            return;
                        }
                        ev.set_hidden(panel, false);
                        ev.set(open, StateValue::Bool(true));
                        let keyed = ev.key().is_some() || ev.access().is_some();
                        let first = keyed.then(|| state.first_row(&enabled)).flatten();
                        ev.request_focus(first.unwrap_or(panel));
                    }))
                };
                let more = tool(
                    cx,
                    &st,
                    (&self.more_label, true),
                    true,
                    Role::Button,
                    Some(toggle),
                );
                cx.bind_semantic_state(more, move |cx| SemanticState {
                    expanded: Some(cx.get(open) == Some(StateValue::Bool(true))),
                    ..SemanticState::default()
                });
                cx.set_hidden(more, true);
                let mut rows = Vec::with_capacity(self.items.len());
                let panel = cx.flex(
                    FlexStyle {
                        axis: Axis::Column,
                        padding: Inset::all(4.0),
                        align: Align::Stretch,
                        size: Sizing {
                            width: Length::Fit,
                            height: Length::Fit,
                        },
                        style: st.panel,
                        ..FlexStyle::default()
                    },
                    |cx| {
                        for item in &self.items {
                            let (run, shared) = (item.run.clone(), Rc::clone(&shared));
                            let pick: Run = Rc::new(RefCell::new(move |ev: &mut EventCx<'_>| {
                                if let Some((state, panel)) = shared.borrow().clone() {
                                    shut(ev, panel, state.more);
                                }
                                if let Some(run) = &run {
                                    (run.borrow_mut())(ev);
                                }
                            }));
                            let row = tool(
                                cx,
                                &st,
                                (&item.label, false),
                                item.enabled,
                                Role::MenuItem,
                                Some(pick),
                            );
                            cx.set_hidden(row, true);
                            rows.push(row.id());
                        }
                    },
                );
                cx.anchored(
                    panel,
                    more,
                    Anchoring {
                        side: Side::Bottom,
                        align: AnchorAlign::End,
                        gap: 4.0,
                        ..Anchoring::default()
                    },
                );
                cx.shadow(panel, Shadow::FLOATING);
                cx.light_dismiss(panel);
                cx.focusable(panel, true);
                cx.set_hidden(panel, true);
                cx.semantics(panel, Semantics::role(Role::Menu));
                let (at_more, at_panel) = (more.id(), panel.id());
                cx.on_key(panel, move |ev| {
                    if ev.dismissed() || pressed_key(ev) == Some(Key::Escape) {
                        ev.stop_propagation();
                        shut(ev, at_panel, at_more);
                    }
                });
                let state = Rc::new(ToolbarState {
                    tools: nodes
                        .iter()
                        .zip(&self.items)
                        .zip(rows)
                        .map(|((&node, item), row)| Tool {
                            node,
                            row,
                            priority: item.priority,
                        })
                        .collect(),
                    more: more.id(),
                    gap: st.gap,
                    padding: st.padding.left + st.padding.right,
                    more_width: st.more_width,
                    widths: RefCell::new(vec![0.0; self.items.len()]),
                    folded: RefCell::new(vec![false; self.items.len()]),
                });
                *shared.borrow_mut() = Some((Rc::clone(&state), panel.id()));
                built = Some(state);
            },
        );
        cx.clip(bar, true);
        let mut semantics = Semantics::role(Role::Group);
        semantics.label = Some(self.label.clone());
        cx.semantics(bar, semantics);
        if let Some(state) = built.filter(|_| cx.is_reactive()) {
            if let Some(handle) = self.handle {
                cx.bind_control(handle.0, state.more, Rc::clone(&state));
            }
            watch_width(cx, bar, state);
        }
        bar.id()
    }
}

/// Fold the tools each time the bar's width changes.
fn watch_width(cx: &mut BuildCx<'_>, bar: Handle, state: Rc<ToolbarState>) {
    let width = cx.state(StateValue::Float(0.0));
    cx.watch(
        bar,
        NoticeKinds::SIZE,
        Box::new(move |notice, states| {
            if let Notice::Size(size) = notice {
                states.set(width, StateValue::Float(size.x));
            }
        }),
    );
    cx.structure(|s| {
        s.store.add_structure_hook(bar.id(), [width], move |s, _| {
            if let Some(StateValue::Float(w)) = s.states.get(width) {
                state.fit(s.store, w);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lowest_priority_gives_way_first_and_the_later_of_a_tie() {
        let widths = [40.0, 40.0, 40.0, 40.0];
        let priorities = [3, 0, 0, 1];
        // Everything fits: 4 × 40 + 3 × 4 = 172.
        assert_eq!(give_way(&widths, &priorities, 172.0, 4.0, 20.0), [false; 4]);
        // Short by a little: the latest of the least important goes, and
        // the more button takes its room.
        assert_eq!(
            give_way(&widths, &priorities, 171.0, 4.0, 20.0),
            [false, false, true, false]
        );
        assert_eq!(
            give_way(&widths, &priorities, 120.0, 4.0, 20.0),
            [false, true, true, false]
        );
        assert_eq!(
            give_way(&widths, &priorities, 100.0, 4.0, 20.0),
            [false, true, true, true]
        );
        assert_eq!(give_way(&widths, &priorities, 10.0, 4.0, 20.0), [true; 4]);
    }
}
