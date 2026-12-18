//! The seam adaptive navigation stands on: an app's top-level destinations
//! as a bottom bar, a rail or a sidebar by size class, beside the page of
//! the one selected.
//!
//! The navigation's root holds the paged stack of its pages and a strip
//! holding the list of destination buttons. How the strip stands follows
//! the size class the environment gives the root (the window's, or the
//! nearest adaptive scope's), by default:
//!
//! - compact: a bar along the bottom, the destinations sharing its width,
//!   each icon above its caption;
//! - medium: a rail along the leading edge, the destinations stacked from
//!   the top, each icon above its caption;
//! - expanded: a sidebar along the leading edge, each icon beside its
//!   caption.
//!
//! A press on a destination selects it; so do the arrows while one has the
//! focus (along the bar, mirrored right to left, or up and down the rail and
//! the sidebar), Home and End going to the first and last. The destinations
//! are one Tab stop, landing on the selected one.
//!
//! Every page builds once. A size class change re-arranges the same nodes —
//! the strip moves to the other side of the pages and turns its axis — so
//! the pages' state and the focus survive it.

use std::cell::Cell;
use std::rc::Rc;

use crate::adaptive::{AnchorId, EnvField, SizeClass};
use crate::press::{caption_leaf, line};
use crate::{
    Align, Axis, BoxStyle, BuildCx, ColorToken, DirtyClass, DispatchPhase, EventCx, FlexStyle,
    Handle, Inset, InteractionStyle, Justify, Key, Length, LengthToken, NodeId, NodeStore,
    PageTransition, PointerButtons, PointerPhase, Rgba, Role, SemanticState, Semantics, Sizing,
    StateId, StateStore, StateValue,
};

/// How adaptive navigation lays its destinations out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavigationLayout {
    /// A bar along the bottom, the destinations sharing its width, each icon
    /// above its caption.
    Bar,
    /// A narrow rail along the leading edge, the destinations stacked from
    /// the top, each icon above its caption.
    Rail,
    /// A sidebar along the leading edge, each icon beside its caption.
    Sidebar,
}

/// How adaptive navigation looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveNavigationStyle {
    /// The control's own size within its parent (default `Fill` both ways).
    pub size: Sizing,
    /// Behind the destinations.
    pub bar: BoxStyle,
    /// A destination at rest, under the pointer, and selected.
    pub deselected: BoxStyle,
    pub hover: BoxStyle,
    pub selected: BoxStyle,
    /// The captions' ink, and their size.
    pub caption: Rgba,
    pub caption_size: f32,
    /// Around the destinations, and between them.
    pub padding: Inset,
    pub gap: f32,
    /// Around a destination's icon and caption.
    pub item_padding: Inset,
    /// The rail's width and the sidebar's.
    pub rail_width: f32,
    pub sidebar_width: f32,
    /// The layout at each size class: compact, medium, expanded.
    pub layouts: [NavigationLayout; 3],
    /// How the pages trade places.
    pub transition: PageTransition,
}

impl Default for AdaptiveNavigationStyle {
    fn default() -> Self {
        AdaptiveNavigationStyle {
            size: Sizing::fill(),
            bar: BoxStyle::solid(ColorToken::Surface.rgba()),
            deselected: BoxStyle::NONE.with_radius(16.0),
            hover: BoxStyle::solid(ColorToken::OnSurface.alpha(0.08)).with_radius(16.0),
            selected: BoxStyle::solid(ColorToken::Primary.alpha(0.2)).with_radius(16.0),
            caption: ColorToken::Foreground.rgba(),
            caption_size: 14.0,
            padding: Inset::all(8.0),
            gap: 4.0,
            item_padding: Inset::all(8.0),
            rail_width: 80.0,
            sidebar_width: 240.0,
            layouts: [
                NavigationLayout::Bar,
                NavigationLayout::Rail,
                NavigationLayout::Sidebar,
            ],
            transition: PageTransition::Fade,
        }
    }
}

/// What runs with a destination selected by the user.
pub type OnSelect = Rc<dyn Fn(&mut EventCx<'_>, usize)>;

/// A destination's button as [`Destinations::list`] builds it: its caption
/// and what builds its icon, if it has one.
pub struct NavigationButton<'a> {
    pub caption: &'a str,
    pub icon: Option<&'a dyn Fn(&mut BuildCx<'_>)>,
}

/// Adaptive navigation's nodes: its root holding the paged stack of its
/// pages (`content`) and the `strip`, which holds the `list` of buttons or
/// is that list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavNodes {
    pub root: NodeId,
    pub strip: NodeId,
    pub list: NodeId,
    pub content: NodeId,
}

/// Attached adaptive navigation; see the [module docs](self). Clones share
/// it.
#[derive(Clone)]
pub struct Destinations(Rc<Seam>);

/// One destination's button and whether it is selected: its look.
#[derive(Debug, Clone, Copy)]
struct Item {
    button: NodeId,
    on: StateId,
}

struct Seam {
    nodes: NavNodes,
    items: Vec<Item>,
    /// The selected destination, `-1` for none.
    selected: StateId,
    anchor: Cell<Option<AnchorId>>,
    layout: Cell<Option<NavigationLayout>>,
    style: AdaptiveNavigationStyle,
    transition: Cell<PageTransition>,
    on_change: OnSelect,
}

impl Destinations {
    /// Builds the list of `buttons` into `cx`'s parent, the strip, as
    /// `style` draws them, `selected` the one selected; their nodes, in
    /// order, and the list's.
    pub fn list(
        cx: &mut BuildCx<'_>,
        style: &AdaptiveNavigationStyle,
        buttons: &[NavigationButton<'_>],
        selected: Option<usize>,
    ) -> (NodeId, Vec<NodeId>) {
        let mut nodes = Vec::with_capacity(buttons.len());
        let list = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: style.gap,
                padding: style.padding,
                align: Align::Stretch,
                justify: Justify::Start,
                size: Sizing::fill(),
                style: style.bar,
            },
            |cx| {
                for (i, b) in buttons.iter().enumerate() {
                    let button = cx.flex(
                        FlexStyle {
                            axis: Axis::Column,
                            gap: LengthToken::SpacingSmall.dp(),
                            padding: style.item_padding,
                            align: Align::Center,
                            justify: Justify::Center,
                            size: Sizing {
                                width: Length::fill(),
                                height: Length::Fit,
                            },
                            style: if selected == Some(i) {
                                style.selected
                            } else {
                                style.deselected
                            },
                        },
                        |cx| {
                            if let Some(icon) = b.icon {
                                icon(cx);
                            }
                            caption_leaf(cx, line(b.caption, style.caption_size, style.caption));
                        },
                    );
                    nodes.push(button.id());
                }
            },
        );
        (list.id(), nodes)
    }

    /// Make `nodes` adaptive navigation drawn as `style` says, its
    /// `buttons` — each with its caption, in order, inside `nodes.list` —
    /// selecting the pages in `nodes.content`, `selected` the one shown;
    /// `on_change` runs with each destination the user selects.
    pub fn attach(
        cx: &mut BuildCx<'_>,
        nodes: NavNodes,
        buttons: &[(NodeId, &str)],
        style: AdaptiveNavigationStyle,
        selected: Option<usize>,
        on_change: OnSelect,
    ) -> Destinations {
        let selected = selected.filter(|&i| i < buttons.len());
        let chosen = cx.state(StateValue::Int(selected.map_or(-1, |i| i as i32)));
        let content = Handle::of(nodes.content);
        cx.page(content, selected);
        cx.clip(content, true);
        let list = Handle::of(nodes.list);
        cx.semantics(list, Semantics::role(Role::TabList));
        cx.roving(list);
        let mut items = Vec::with_capacity(buttons.len());
        let mut hovers = Vec::with_capacity(buttons.len());
        for (i, &(button, caption)) in buttons.iter().enumerate() {
            let on = cx.state(StateValue::Bool(selected == Some(i)));
            let hover = cx.state(StateValue::Bool(false));
            items.push(Item { button, on });
            hovers.push(hover);
            let button = Handle::of(button);
            cx.focusable(button, true);
            cx.semantics(button, Semantics::role(Role::Tab).with_label(caption));
            cx.interaction_style(
                button,
                InteractionStyle {
                    resting: style.deselected,
                    hover: style.hover,
                    pressed: style.selected,
                    pressed_cell: Some(on),
                    hover_cell: Some(hover),
                },
            );
        }
        let seam = Rc::new(Seam {
            nodes,
            items,
            selected: chosen,
            anchor: Cell::new(None),
            layout: Cell::new(None),
            style,
            transition: Cell::new(style.transition),
            on_change,
        });
        for (i, item) in seam.items.iter().enumerate() {
            let hover = hovers[i];
            let d = Rc::clone(&seam);
            let button = Handle::of(item.button);
            cx.on_pointer(button, move |ev| {
                if ev.phase() == DispatchPhase::Capture {
                    return;
                }
                let Some(p) = ev.pointer().copied() else {
                    return;
                };
                match p.phase {
                    PointerPhase::Enter => {
                        ev.set(hover, StateValue::Bool(true));
                    }
                    PointerPhase::Leave => {
                        ev.set(hover, StateValue::Bool(false));
                    }
                    PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                        d.select(ev, i);
                        if ev.focused() != Some(d.items[i].button) {
                            ev.request_focus(d.items[i].button);
                        }
                    }
                    _ => {}
                }
            });
            let d = Rc::clone(&seam);
            cx.on_key(button, move |ev| d.key(ev, i));
        }
        let arranged = Rc::clone(&seam);
        cx.structure(move |s| {
            let anchor = s.states.anchor_env(nodes.root, None);
            let class = s
                .states
                .anchor_cell(anchor, EnvField::SizeClass)
                .expect("an anchored field");
            arranged.anchor.set(Some(anchor));
            arranged.arrange(s.store, s.states);
            let selected = arranged.selected;
            s.store
                .add_structure_hook(nodes.list, [class, selected], move |s, _| {
                    arranged.arrange(s.store, s.states);
                });
        });
        Destinations(seam)
    }

    /// Select destination `to`, reporting it; past the last one, a no-op.
    pub fn select(&self, ev: &mut EventCx<'_>, to: usize) {
        self.0.select(ev, to);
    }

    /// Select destination `to` as code tells it, none for `None` or one past
    /// the last: nothing is reported.
    pub fn set(&self, states: &mut StateStore, to: Option<usize>) {
        let to = to.filter(|&i| i < self.0.items.len());
        for (i, item) in self.0.items.iter().enumerate() {
            states.set(item.on, StateValue::Bool(to == Some(i)));
        }
        states.set(
            self.0.selected,
            StateValue::Int(to.map_or(-1, |i| i as i32)),
        );
    }

    /// Turn the pages as `transition` says from now on.
    pub fn set_transition(&self, transition: PageTransition) {
        self.0.transition.set(transition);
    }

    /// The selected destination, `None` for none.
    pub fn selected(&self, ev: &EventCx<'_>) -> Option<usize> {
        self.0.chosen(ev)
    }

    /// How the destinations are laid out now, `None` before their first
    /// arrangement.
    pub fn layout(&self) -> Option<NavigationLayout> {
        self.0.layout.get()
    }

    /// Lets go of what follows the size class, as the buttons are built
    /// again.
    pub fn release(&self, states: &mut StateStore) {
        if let Some(anchor) = self.0.anchor.take() {
            states.release_anchor(anchor);
        }
    }
}

impl Seam {
    fn chosen(&self, ev: &EventCx<'_>) -> Option<usize> {
        match ev.get(self.selected) {
            Some(StateValue::Int(i)) if i >= 0 => Some(i as usize),
            _ => None,
        }
    }

    fn select(&self, ev: &mut EventCx<'_>, to: usize) {
        let was = self.chosen(ev);
        if was == Some(to) || to >= self.items.len() {
            return;
        }
        if let Some(old) = was.and_then(|w| self.items.get(w)) {
            ev.set(old.on, StateValue::Bool(false));
        }
        ev.set(self.items[to].on, StateValue::Bool(true));
        ev.set(self.selected, StateValue::Int(to as i32));
        (self.on_change)(ev, to);
    }

    /// Select destination `to` and give it the focus.
    fn go(&self, ev: &mut EventCx<'_>, to: usize) {
        self.select(ev, to);
        ev.request_focus(self.items[to].button);
    }

    /// What a key on destination `at` asks.
    fn key(&self, ev: &mut EventCx<'_>, at: usize) {
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let m = k.modifiers;
        if m.shift || m.control || m.alt || m.logo {
            return;
        }
        let along = self.layout.get() == Some(NavigationLayout::Bar);
        let across = if ev.reads_rtl() { -1 } else { 1 };
        let last = self.items.len() - 1;
        let step = |by: i32| (at as i32 + by).clamp(0, last as i32) as usize;
        let to = match k.key {
            Key::Left if along => Some(step(-across)),
            Key::Right if along => Some(step(across)),
            Key::Up if !along => Some(step(-1)),
            Key::Down if !along => Some(step(1)),
            Key::Home => Some(0),
            Key::End => Some(last),
            Key::Enter | Key::Space => {
                if !k.repeat {
                    self.select(ev, at);
                }
                ev.stop_propagation();
                return;
            }
            _ => None,
        };
        if let Some(to) = to {
            self.go(ev, to);
            ev.stop_propagation();
        }
    }

    /// Arrange the destinations for the size class at the root, show the
    /// selected one's page, and announce each one's place and selection.
    fn arrange(&self, store: &mut NodeStore, states: &mut StateStore) {
        let Some(anchor) = self.anchor.get() else {
            return;
        };
        if !store.arena().is_live(self.nodes.root) {
            states.release_anchor(anchor);
            self.anchor.set(None);
            return;
        }
        let class = states.env().size_class(anchor).unwrap_or_default();
        let layout = self.style.layouts[match class {
            SizeClass::Compact => 0,
            SizeClass::Medium => 1,
            SizeClass::Expanded => 2,
        }];
        if self.layout.get() != Some(layout) {
            self.lay_out(store, layout);
            self.layout.set(Some(layout));
        }
        let selected = match states.get(self.selected) {
            Some(StateValue::Int(i)) if i >= 0 => Some(i as usize),
            _ => None,
        };
        if store.shown_page(self.nodes.content) != selected {
            store.set_page(self.nodes.content, selected, self.transition.get());
        }
        let n = self.items.len() as u32;
        for (at, item) in self.items.iter().enumerate() {
            store.set_semantic_state(
                item.button,
                SemanticState {
                    selected: Some(selected == Some(at)),
                    position: Some((at as u32 + 1, n)),
                    ..SemanticState::default()
                },
            );
        }
    }

    /// Lay the navigation out as `layout`: the strip below the pages or
    /// before them, its list along its axis, and each destination's icon
    /// above or beside its caption.
    fn lay_out(&self, store: &mut NodeStore, layout: NavigationLayout) {
        let style = self.style;
        let NavNodes {
            root,
            strip,
            list,
            content,
        } = self.nodes;
        let bar = layout == NavigationLayout::Bar;
        store.set_flex_arrangement(
            root,
            (
                if bar { Axis::Column } else { Axis::Row },
                Justify::Start,
                Align::Stretch,
            ),
        );
        store.arena_detach(strip);
        store.arena_insert_before(root, strip, (!bar).then_some(content));
        let all =
            DirtyClass::MEASURE | DirtyClass::LAYOUT | DirtyClass::PAINT | DirtyClass::SEMANTICS;
        store.mark_dirty(root, all);
        store.mark_dirty(strip, all);
        let (axis, size) = match layout {
            NavigationLayout::Bar => (
                Axis::Row,
                Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
            ),
            NavigationLayout::Rail => (
                Axis::Column,
                Sizing {
                    width: Length::Fixed(style.rail_width),
                    height: Length::fill(),
                },
            ),
            NavigationLayout::Sidebar => (
                Axis::Column,
                Sizing {
                    width: Length::Fixed(style.sidebar_width),
                    height: Length::fill(),
                },
            ),
        };
        if list != strip {
            store.set_fixed_size(
                list,
                Sizing {
                    width: Length::fill(),
                    height: if bar { Length::Fit } else { Length::fill() },
                },
            );
        }
        store.set_fixed_size(strip, size);
        store.set_fixed_size(content, Sizing::fill());
        store.set_flex_arrangement(list, (axis, Justify::Start, Align::Stretch));
        let beside = layout == NavigationLayout::Sidebar;
        for item in &self.items {
            store.set_flex_arrangement(
                item.button,
                if beside {
                    (Axis::Row, Justify::Start, Align::Center)
                } else {
                    (Axis::Column, Justify::Center, Align::Center)
                },
            );
            store.set_gap(item.button, if beside { 12.0 } else { 4.0 });
        }
    }
}
