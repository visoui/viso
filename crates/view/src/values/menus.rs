//! A view's menus: a `Menu` or `ContextMenu`, the panel the compiler gathers
//! its items into, its items' rows and their submenus, and a `MenuBar` and
//! its titles, on the menu parts every menu shares.
//!
//! Each node of a menu delivers its own part — an item builds its row, a
//! title its label, a panel takes its open cell — and then the menu it
//! belongs to is put together again from what its nodes built, in the order
//! they stand: its panels its levels, their items their rows, a separator
//! starting a section. A menu put together again while it shows closes; one
//! whose rows went since is put together again, without them, as it is next
//! used. Its nodes hand it their samples, and a pick fires its item's routes
//! once the host is free.

use std::cell::RefCell;
use std::rc::Rc;

use viso_behavior::Value;
use viso_schema::view::route::EventRoute;
use viso_ui::menu::{
    self, BarState, Columns, Level, Mark, MarkCell, MenuBarStyle, MenuState, MenuStyle, Pick, Row,
    RowSpec, Start, TitleLook,
};
use viso_ui::mnemonic::Mnemonic;
use viso_ui::press;
use viso_ui::split_button::split_button;
use viso_ui::{
    AnchorAlign, Anchoring, BoxRules, BuildCx, CornerRadii, EventCx, Key, LookValue, NodeId,
    NodeStore, PointerPhase, Side, Span, SpanInset, StateId, StateValue, StructureCx, TextRequest,
    Vec2,
};

use super::{Delivery, Parts, VALUE, at, placement, truth, unbuild};
use crate::control::{ControlInput, field};
use crate::host::ViewHost;

/// What a menu item's row built: everything a row of its level is made of.
#[derive(Clone)]
pub(crate) struct ItemRow {
    row: NodeId,
    /// Its mark's column, shown while its level has a marked row.
    slot: Option<NodeId>,
    lit: StateId,
    enabled: bool,
    /// A marked row's cell, glyph and whether it is a radio item's.
    mark: Option<(StateId, NodeId, bool)>,
    label: NodeId,
    request: TextRequest,
    mnemonic: Mnemonic,
    pick: Pick,
}

impl ItemRow {
    fn row(&self, section: u32) -> Row {
        Row {
            node: self.row,
            lit: self.lit,
            enabled: self.enabled,
            sub: None,
            mark: self
                .mark
                .map(|(cell, glyph, radio)| MarkCell { cell, glyph, radio }),
            key: self.mnemonic.text.to_lowercase(),
            label: self.label,
            request: self.request.clone(),
            mnemonic: self.mnemonic.clone(),
            pick: Some(Rc::clone(&self.pick)),
            section,
        }
    }
}

/// What a menu's node built.
#[derive(Clone)]
enum Entry {
    Item(ItemRow),
    Title(TitleLook),
    Separator,
}

/// What a root of menus is.
#[derive(Clone, Copy, PartialEq)]
enum RootKind {
    /// A `Menu`, its panel where this says against it.
    Anchored(Anchoring),
    /// A `ContextMenu`.
    Context,
    /// A `MenuBar`.
    Bar,
}

/// A panel as put together: its rows, each an item and the panel of its
/// submenu, if any.
#[derive(Clone)]
struct Plan {
    panel: NodeId,
    open: StateId,
    rows: Vec<(ItemRow, u32, Option<Plan>)>,
}

/// One menu of a root: its plan and the state built from it.
struct Built {
    plan: Plan,
    state: Rc<MenuState>,
}

/// A menu bar's title as put together.
struct TitleBuilt {
    look: TitleLook,
    menu: Built,
}

/// What a root of menus made.
struct Root {
    kind: RootKind,
    /// The button that opens a `SplitButton`'s menu, announced as expanded
    /// while it shows.
    opener: Option<NodeId>,
    /// A `Menu`'s or `ContextMenu`'s menu.
    menu: Option<Built>,
    /// A `MenuBar`'s titles, and the bar built from them.
    titles: Vec<TitleBuilt>,
    bar: Option<Rc<BarState>>,
}

/// The menus of a view: each root's, what each of their nodes built, each
/// panel's open cell, and the routes their picks fire once the host is free.
#[derive(Default)]
pub(crate) struct Menus {
    roots: Vec<(NodeId, Root)>,
    entries: Vec<(NodeId, Entry)>,
    panels: Vec<(NodeId, StateId)>,
    queue: Rc<RefCell<Vec<(NodeId, EventRoute, Value)>>>,
}

impl Menus {
    /// Drops what the nodes `live` no longer holds made.
    pub(crate) fn prune(&mut self, live: impl Fn(NodeId) -> bool) {
        self.roots.retain(|&(node, _)| live(node));
        self.entries.retain(|&(node, _)| live(node));
        self.panels.retain(|&(node, _)| live(node));
    }

    pub(crate) fn clear(&mut self) {
        self.roots.clear();
        self.entries.clear();
        self.panels.clear();
        self.queue.borrow_mut().clear();
    }

    /// The routes picks asked for, in order, which the host fires as it is
    /// free.
    pub(crate) fn take_queued(&self) -> Vec<(NodeId, EventRoute, Value)> {
        std::mem::take(&mut *self.queue.borrow_mut())
    }

    fn entry(&self, node: NodeId) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|(n, _)| *n == node)
            .map(|(_, e)| e)
    }

    fn panel(&self, node: NodeId) -> Option<StateId> {
        self.panels
            .iter()
            .find(|(n, _)| *n == node)
            .map(|&(_, open)| open)
    }

    fn root(&self, node: NodeId) -> Option<&Root> {
        self.roots.iter().find(|(n, _)| *n == node).map(|(_, r)| r)
    }

    fn root_mut(&mut self, node: NodeId) -> Option<&mut Root> {
        self.roots
            .iter_mut()
            .find(|(n, _)| *n == node)
            .map(|(_, r)| r)
    }

    /// The root of menus `node` lies in, itself included.
    fn owner(&self, store: &NodeStore, node: NodeId) -> Option<NodeId> {
        let mut at = Some(node);
        while let Some(n) = at {
            if self.root(n).is_some() {
                return Some(n);
            }
            at = store.parent(n);
        }
        None
    }

    /// The menu of `Menu` or `ContextMenu` node `root`, put together again
    /// without the rows that went if any did: `live` says which nodes stand.
    pub(crate) fn menu(
        &mut self,
        root: NodeId,
        live: impl Fn(NodeId) -> bool,
    ) -> Option<Rc<MenuState>> {
        let built = self.root_mut(root)?.menu.as_mut()?;
        if !plan_lives(&built.plan, &live) {
            built.state = Rc::new(state_of(&built.plan, &live));
        }
        Some(Rc::clone(&built.state))
    }

    /// The bar of `MenuBar` node `root`.
    pub(crate) fn bar(&self, root: NodeId) -> Option<Rc<BarState>> {
        self.root(root)?.bar.clone()
    }

    /// The menu node `node` — a panel or a row — belongs to, by the root it
    /// lies in.
    fn menu_holding(&self, root: NodeId, node: NodeId) -> Option<Rc<MenuState>> {
        let r = self.root(root)?;
        match r.kind {
            RootKind::Bar => r
                .titles
                .iter()
                .find(|t| {
                    t.menu.state.level_of(node).is_some() || t.menu.state.row_of(node).is_some()
                })
                .map(|t| Rc::clone(&t.menu.state)),
            _ => r.menu.as_ref().map(|b| Rc::clone(&b.state)),
        }
    }

    /// Notes that `root` is a root of menus of `kind`.
    fn set_root(&mut self, root: NodeId, kind: RootKind) {
        match self.root_mut(root) {
            Some(r) => r.kind = kind,
            None => self.roots.push((
                root,
                Root {
                    kind,
                    opener: None,
                    menu: None,
                    titles: Vec::new(),
                    bar: None,
                },
            )),
        }
    }

    fn set_entry(&mut self, node: NodeId, entry: Entry) {
        match self.entries.iter_mut().find(|(n, _)| *n == node) {
            Some((_, e)) => *e = entry,
            None => self.entries.push((node, entry)),
        }
    }

    /// Puts together again the menus of the root `node` lies in, if it lies
    /// in one.
    fn assemble_owner(&mut self, cx: &mut StructureCx<'_>, node: NodeId) {
        if let Some(root) = self.owner(cx.store, node) {
            self.assemble(cx, root);
        }
    }

    /// Puts together again the menus of root `root` from what its nodes
    /// built; one that showed closes.
    fn assemble(&mut self, cx: &mut StructureCx<'_>, root: NodeId) {
        let Some(kind) = self.root(root).map(|r| r.kind) else {
            return;
        };
        if let Some(r) = self.root(root) {
            for state in r
                .menu
                .iter()
                .map(|b| &b.state)
                .chain(r.titles.iter().map(|t| &t.menu.state))
            {
                shut(cx, state);
            }
        }
        let style = MenuStyle::default();
        match kind {
            RootKind::Anchored(_) | RootKind::Context => {
                let how = match kind {
                    RootKind::Anchored(how) => how,
                    _ => Anchoring {
                        side: Side::End,
                        align: AnchorAlign::Start,
                        gap: 0.0,
                        ..style.placement
                    },
                };
                let panel = cx
                    .store
                    .arena()
                    .children(root)
                    .find(|&kid| self.panel(kid).is_some());
                let opener = self.root(root).and_then(|r| r.opener);
                let menu = panel.map(|panel| {
                    let plan = self.plan(cx, panel, root, how, &style, true);
                    if let Some(opener) = opener {
                        let mut build =
                            BuildCx::with_parent(cx.store, cx.states, cx.bindings, root);
                        menu::announce_expanded(&mut build, opener, plan.open);
                    }
                    let state = Rc::new(state_of(&plan, &|_| true));
                    Built { plan, state }
                });
                if let Some(r) = self.root_mut(root) {
                    r.menu = menu;
                }
            }
            RootKind::Bar => {
                let bar = MenuBarStyle::default();
                let kids: Vec<NodeId> = cx.store.arena().children(root).collect();
                let mut titles = Vec::new();
                for kid in kids {
                    let Some(Entry::Title(look)) = self.entry(kid).cloned() else {
                        continue;
                    };
                    let Some(panel) = cx
                        .store
                        .arena()
                        .children(kid)
                        .find(|&k| self.panel(k).is_some())
                    else {
                        continue;
                    };
                    let plan = self.plan(cx, panel, kid, bar.menu.placement, &bar.menu, true);
                    let state = Rc::new(state_of(&plan, &|_| true));
                    let mut build = BuildCx::with_parent(cx.store, cx.states, cx.bindings, kid);
                    menu::announce_expanded(&mut build, look.node.id(), plan.open);
                    titles.push(TitleBuilt {
                        look,
                        menu: Built { plan, state },
                    });
                }
                let joined = titles
                    .iter()
                    .map(|t| t.look.clone().with_menu(Rc::clone(&t.menu.state)))
                    .collect();
                let state = BarState::new(root, joined);
                if let Some(r) = self.root_mut(root) {
                    r.titles = titles;
                    r.bar = Some(state);
                }
            }
        }
    }

    /// Hangs panel `panel` against `anchor` the way `how` says, and plans
    /// its rows and their submenus; `root` for a menu's first panel.
    fn plan(
        &self,
        cx: &mut StructureCx<'_>,
        panel: NodeId,
        anchor: NodeId,
        how: Anchoring,
        style: &MenuStyle,
        root: bool,
    ) -> Plan {
        let open = self.panel(panel).expect("a planned panel delivered");
        hang(cx.store, panel, anchor, how, style, root);
        let kids: Vec<NodeId> = cx.store.arena().children(panel).collect();
        let mut rows = Vec::new();
        let mut section = 0;
        for kid in kids {
            match self.entry(kid) {
                Some(Entry::Separator) => section += 1,
                Some(Entry::Item(item)) => {
                    let item = item.clone();
                    let sub = cx
                        .store
                        .arena()
                        .children(kid)
                        .find(|&k| self.panel(k).is_some())
                        .map(|sub| {
                            let plan = self.plan(cx, sub, kid, menu::beside(style), style, false);
                            let mut build =
                                BuildCx::with_parent(cx.store, cx.states, cx.bindings, kid);
                            menu::announce_expanded(&mut build, item.row, plan.open);
                            plan
                        });
                    rows.push((item, section, sub));
                }
                _ => {}
            }
        }
        // A level with a marked row keeps the mark's column on every row.
        let marked = rows.iter().any(|(item, _, _)| item.mark.is_some());
        for (item, _, _) in &rows {
            if let Some(slot) = item.slot {
                cx.store.set_hidden(slot, !marked);
            }
        }
        Plan { panel, open, rows }
    }
}

/// Makes `panel` a menu's panel against `anchor` the way `how` says: an
/// anchored layer in `style`'s look taking the focus, and, for a menu's
/// first panel (`root`), closed by a press outside.
fn hang(
    store: &mut NodeStore,
    panel: NodeId,
    anchor: NodeId,
    how: Anchoring,
    style: &MenuStyle,
    root: bool,
) {
    store.set_anchor(panel, Some((anchor, how)));
    store.set_shadow(panel, style.shadow);
    store.set_light_dismiss(panel, root);
    store.set_focusable(panel, true);
    store.set_fill(panel, style.panel.fill);
    store.set_border(panel, style.panel.border);
    store.present(
        panel,
        LookValue::Radius(CornerRadii::uniform(style.panel.radius, 0.0)),
    );
    store.set_box_rules(
        panel,
        BoxRules {
            min_width: Span::dp(style.min_width),
            ..BoxRules::NONE
        },
    );
}

/// Closes `state` where it shows, as the menu it is goes: its panels hide
/// and their cells say so.
fn shut(cx: &mut StructureCx<'_>, state: &MenuState) {
    if !state.is_open() {
        return;
    }
    for level in &state.levels {
        cx.store.set_hidden(level.panel, true);
        cx.states.set(level.open, StateValue::Bool(false));
    }
}

/// Whether every panel and row of `plan` stands.
fn plan_lives(plan: &Plan, live: &impl Fn(NodeId) -> bool) -> bool {
    live(plan.panel)
        && plan.rows.iter().all(|(item, _, sub)| {
            live(item.row) && sub.as_ref().is_none_or(|sub| plan_lives(sub, live))
        })
}

/// The menu `plan` makes of the rows `live` says stand.
fn state_of(plan: &Plan, live: &impl Fn(NodeId) -> bool) -> MenuState {
    let mut levels = Vec::new();
    level_of(plan, None, live, &mut levels);
    MenuState::new(
        levels.into_iter().map(|l| l.expect("built")).collect(),
        None,
    )
}

fn level_of(
    plan: &Plan,
    parent: Option<(usize, usize)>,
    live: &impl Fn(NodeId) -> bool,
    levels: &mut Vec<Option<Level>>,
) -> usize {
    let index = levels.len();
    levels.push(None);
    let mut rows = Vec::new();
    let mut subs = Vec::new();
    for (item, section, sub) in &plan.rows {
        if !live(item.row) {
            continue;
        }
        if let Some(sub) = sub.as_ref().filter(|sub| live(sub.panel)) {
            subs.push((rows.len(), sub));
        }
        rows.push(item.row(*section));
    }
    for (at, sub) in subs {
        rows[at].sub = Some(level_of(sub, Some((index, at)), live, levels));
    }
    levels[index] = Some(Level {
        panel: plan.panel,
        rows,
        parent,
        open: plan.open,
    });
    index
}

const CAPTION: usize = at(ControlInput::Caption);
const CHORD: usize = at(ControlInput::Chord);
const WRAP: usize = at(ControlInput::Wrap);
const ENABLED: usize = at(ControlInput::Enabled);

/// A `Menu` is a root of menus, its panel where its `placement` says,
/// below its start unless set.
pub(crate) fn menu_root(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [place] = shown!(s, Axis);
    let how = match s.given(at(ControlInput::Axis)) {
        true => {
            let placed = placement(place, false);
            Anchoring {
                side: placed.side,
                align: placed.align,
                ..MenuStyle::default().placement
            }
        }
        false => MenuStyle::default().placement,
    };
    d.host.menus.set_root(d.node, RootKind::Anchored(how));
    d.host.menus.assemble(d.cx, d.node);
}

/// A split button builds its halves inside it, again as its caption
/// changes, and is a root of menus: its chevron opens the menu its items
/// gather into below the whole button, a key opening it with its first item
/// lit, and Down or Up on either half opens it as on a menu's anchor. The
/// main half closes the menu if it shows and reports `triggered`.
pub(crate) fn split_button_parts(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [text] = shown!(s, Caption);
    let node = d.node;
    let live = d.parts.as_ref().is_some_and(|p| p.live(node, d.cx.store));
    if !live || s.changed(CAPTION) {
        unbuild(d.parts, node, d.cx);
        d.host.prune_sinks(|n| d.cx.store.arena().is_live(n));
        let fire = super::signalling(d, EventRoute::Triggered);
        let this = d.host.this.clone();
        let (main, more, keys) = (this.clone(), this.clone(), this);
        let parts = split_button(text.as_str().unwrap_or_default())
            .on_click(move |ev| {
                with_root(&main, node, ev, |state, ev| state.close(ev));
                fire(ev);
            })
            .on_more(move |ev| {
                with_root(&more, node, ev, |state, ev| {
                    if state.is_open() {
                        state.close(ev);
                    } else {
                        let keyed = ev.key().is_some();
                        state.open(ev, None, keyed.then_some(Start::First), None);
                    }
                });
            })
            .keys(move |ev| {
                if !matches!(press::pressed_key(ev), Some(Key::Down | Key::Up)) {
                    return false;
                }
                with_root(&keys, node, ev, |state, ev| state.anchor_key(ev));
                true
            });
        let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
        let built = parts.build_parts(&mut build);
        *d.parts = Some(Parts::Built(built.root));
        d.host
            .menus
            .set_root(node, RootKind::Anchored(MenuStyle::default().placement));
        if let Some(r) = d.host.menus.root_mut(node) {
            r.opener = Some(built.more.node.id());
        }
    }
    d.host.menus.assemble(d.cx, node);
}

/// Runs `f` with the menu of root `root`, as it stands.
fn with_root(
    this: &std::rc::Weak<RefCell<ViewHost>>,
    root: NodeId,
    ev: &mut EventCx<'_>,
    f: impl FnOnce(&MenuState, &mut EventCx<'_>),
) {
    let Some(host) = this.upgrade() else { return };
    let state = {
        let Ok(mut held) = host.try_borrow_mut() else {
            return;
        };
        held.menus.menu(root, |n| ev.rect_of(n).is_some())
    };
    if let Some(state) = state {
        f(&state, ev);
    }
}

/// A `ContextMenu` is a root of menus that takes long presses.
pub(crate) fn context_root(d: &mut Delivery<'_, '_>) {
    if d.showing.first {
        d.cx.store.set_long_pressable(d.node, true);
    }
    d.host.menus.set_root(d.node, RootKind::Context);
    d.host.menus.assemble(d.cx, d.node);
}

/// A `MenuBar` is a root of menus, the window's bar Alt alone or F10 takes
/// the keyboard to.
pub(crate) fn bar_root(d: &mut Delivery<'_, '_>) {
    if d.showing.first {
        d.cx.store.set_menu_bar(Some(d.node));
    }
    d.host.menus.set_root(d.node, RootKind::Bar);
    d.host.menus.assemble(d.cx, d.node);
}

/// A menu's panel takes the cell that says it shows, and starts hidden.
pub(crate) fn menu_panel(d: &mut Delivery<'_, '_>) {
    if d.host.menus.panel(d.node).is_none() {
        let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, d.node);
        let open = build.state(StateValue::Bool(false));
        d.cx.store.set_hidden(d.node, true);
        d.host.menus.panels.push((d.node, open));
    }
    d.host.menus.assemble_owner(d.cx, d.node);
}

/// A separator is a line across its panel, between sections.
pub(crate) fn separator(d: &mut Delivery<'_, '_>) {
    if d.showing.first {
        let style = MenuStyle::default();
        let store = &mut *d.cx.store;
        store.set_fill(d.node, style.rule);
        store.set_box_rules(
            d.node,
            BoxRules {
                margin: SpanInset {
                    top: Span::dp(4.0),
                    bottom: Span::dp(4.0),
                    ..SpanInset::ZERO
                },
                ..BoxRules::NONE
            },
        );
        store.set_hittable(d.node, false);
    }
    d.host.menus.set_entry(d.node, Entry::Separator);
    d.host.menus.assemble_owner(d.cx, d.node);
}

/// A menu item builds its row inside it — its mark's column, its label, its
/// shortcut and the chevron of a submenu — again as what it shows changes,
/// but turns its mark over in place.
pub(crate) fn menu_item(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [text, chord, checked, radio, enabled] = shown!(s, Caption, Chord, Value, Wrap, Enabled);
    let node = d.node;
    let on = truth(checked, false);
    let marked = s.given(VALUE) || s.given(WRAP);
    let mark = marked.then(|| match truth(radio, false) {
        true => Mark::Radio(on),
        false => Mark::Check(on),
    });
    let built = match (&*d.parts, d.host.menus.entry(node)) {
        (Some(parts), Some(Entry::Item(item))) if parts.live(node, d.cx.store) => {
            Some(item.clone())
        }
        _ => None,
    };
    let stale = [CAPTION, CHORD, WRAP, ENABLED]
        .into_iter()
        .any(|at| s.changed(at));
    if let Some(item) = built.filter(|item| !stale && item.mark.is_some() == marked) {
        if let Some((cell, glyph, _)) = item.mark {
            d.cx.states.set(cell, StateValue::Bool(on));
            d.cx.store.set_hidden(glyph, !on);
        }
        return;
    }
    unbuild(d.parts, node, d.cx);
    let submenu = d.cx.store.arena().children(node).next().is_some();
    let queue = Rc::clone(&d.host.menus.queue);
    let pick: Pick = Rc::new(RefCell::new(move |_: &mut EventCx<'_>, checked: bool| {
        let mut queue = queue.borrow_mut();
        if marked {
            queue.push((node, EventRoute::Changed, field(Value::bool(checked))));
        }
        queue.push((node, EventRoute::Triggered, Value::Nil));
    }));
    let label = text.as_str().unwrap_or_default().to_owned();
    let shortcut = crate::route::chord_text(chord);
    let spec = RowSpec {
        label: &label,
        shortcut: shortcut.as_deref(),
        mark,
        enabled: truth(enabled, true),
        icon: None,
        pick: Some(Rc::clone(&pick)),
        submenu,
    };
    let style = MenuStyle::default();
    let columns = Columns {
        mark: true,
        icon: false,
    };
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
    let (row, handle) = menu::row(&mut build, &spec, &style, columns, 0);
    let this = d.host.this.clone();
    let at_row = handle.id();
    build.on_pointer(handle, move |ev| {
        with_menu(&this, at_row, ev, |state, ev| {
            if let Some((level, r)) = state.row_of(at_row) {
                state.row_pointer(ev, level, r);
            }
        });
    });
    let slot = d.cx.store.arena().children(handle.id()).next();
    let item = ItemRow {
        row: row.node,
        slot,
        lit: row.lit,
        enabled: row.enabled,
        mark: row.mark.as_ref().map(|m| (m.cell, m.glyph, m.radio)),
        label: row.label,
        request: row.request.clone(),
        mnemonic: row.mnemonic.clone(),
        pick,
    };
    *d.parts = Some(Parts::Menu(handle.id()));
    d.host.menus.set_entry(node, Entry::Item(item));
    d.host.menus.assemble_owner(d.cx, node);
}

/// A menu bar's item builds its title inside it, again as what it shows
/// changes.
pub(crate) fn menu_title(d: &mut Delivery<'_, '_>) {
    let s = d.showing;
    let [text, enabled] = shown!(s, Caption, Enabled);
    let node = d.node;
    let live = d.parts.as_ref().is_some_and(|p| p.live(node, d.cx.store));
    if live && !s.changed(CAPTION) && !s.changed(ENABLED) {
        return;
    }
    unbuild(d.parts, node, d.cx);
    let label = text.as_str().unwrap_or_default().to_owned();
    let mut build = BuildCx::with_parent(d.cx.store, d.cx.states, d.cx.bindings, node);
    let look = menu::title(
        &mut build,
        &label,
        truth(enabled, true),
        &MenuBarStyle::default(),
    );
    let title = look.node;
    let this = d.host.this.clone();
    build.on_pointer(title, move |ev| {
        with_bar(&this, title.id(), ev, |bar, index, ev| {
            bar.title_pointer(ev, index)
        });
    });
    let this = d.host.this.clone();
    build.on_key(title, move |ev| {
        with_bar(&this, title.id(), ev, |bar, index, ev| {
            bar.title_key(ev, index)
        });
    });
    *d.parts = Some(Parts::Menu(title.id()));
    d.host.menus.set_entry(node, Entry::Title(look));
    d.host.menus.assemble_owner(d.cx, node);
}

/// Runs `f` with the menu row `row` belongs to, then fires what it picked.
fn with_menu(
    this: &std::rc::Weak<RefCell<ViewHost>>,
    row: NodeId,
    ev: &mut EventCx<'_>,
    f: impl FnOnce(&MenuState, &mut EventCx<'_>),
) {
    let Some(host) = this.upgrade() else { return };
    let state = {
        let Ok(held) = host.try_borrow() else {
            return;
        };
        held.menus.holding_row(row)
    };
    if let Some(state) = state {
        f(&state, ev);
    }
    if let Ok(mut held) = host.try_borrow_mut() {
        held.fire_queued(ev);
    }
}

/// Runs `f` with the bar title `title` belongs to and its index there.
fn with_bar(
    this: &std::rc::Weak<RefCell<ViewHost>>,
    title: NodeId,
    ev: &mut EventCx<'_>,
    f: impl FnOnce(&BarState, usize, &mut EventCx<'_>),
) {
    let Some(host) = this.upgrade() else { return };
    let bar = {
        let Ok(held) = host.try_borrow() else {
            return;
        };
        held.menus.roots.iter().find_map(|(_, r)| {
            let bar = r.bar.as_ref()?;
            let index = bar.titles().iter().position(|t| t.node == title)?;
            Some((Rc::clone(bar), index))
        })
    };
    if let Some((bar, index)) = bar {
        f(&bar, index, ev);
    }
    if let Ok(mut held) = host.try_borrow_mut() {
        held.fire_queued(ev);
    }
}

/// A `Menu`'s or `ContextMenu`'s response to a sample on what it opens on:
/// a sample from inside its panels is theirs.
pub(crate) fn drive_root(host: &mut ViewHost, cx: &mut EventCx<'_>, context: bool) {
    let Some(node) = cx.node() else { return };
    let Some(state) = host.menus.menu(node, |n| cx.rect_of(n).is_some()) else {
        return;
    };
    if let Some(p) = cx.pointer().copied() {
        let at = Vec2::new(p.x, p.y);
        if state.is_open() && state.holds(cx, at) && p.phase != PointerPhase::Leave {
            return;
        }
        match context {
            true => state.context_pointer(cx),
            false => state.anchor_pointer(cx),
        }
    } else {
        if state.has_focus(cx) {
            return;
        }
        match context {
            true => state.context_key(cx),
            false => state.anchor_key(cx),
        }
    }
}

/// A menu's panel's response: the keys move through it, and the pointer
/// over a menu's first panel highlights the rows it crosses.
pub(crate) fn drive_panel(host: &mut ViewHost, cx: &mut EventCx<'_>) {
    let Some(panel) = cx.node() else { return };
    let Some(root) = host.menus.owner_of_panel(panel) else {
        return;
    };
    let Some(state) = host.menus.menu_holding(root, panel) else {
        return;
    };
    let Some(level) = state.level_of(panel) else {
        return;
    };
    if cx.pointer().is_some() {
        if level == 0 {
            state.panel_pointer(cx);
        }
    } else {
        state.panel_key(cx, level);
    }
}

/// A menu bar's response: Alt alone or F10, the cues, and the focus
/// leaving it.
pub(crate) fn drive_bar(host: &mut ViewHost, cx: &mut EventCx<'_>) {
    let Some(node) = cx.node() else { return };
    if cx.pointer().is_some() {
        return;
    }
    if let Some(bar) = host.menus.bar(node) {
        bar.bar_key(cx);
    }
}

impl Menus {
    /// The menu whose rows hold `row`.
    fn holding_row(&self, row: NodeId) -> Option<Rc<MenuState>> {
        self.roots.iter().find_map(|(_, r)| {
            r.menu
                .iter()
                .chain(r.titles.iter().map(|t| &t.menu))
                .find(|b| b.state.row_of(row).is_some())
                .map(|b| Rc::clone(&b.state))
        })
    }

    /// The root whose menus hold panel `panel`.
    fn owner_of_panel(&self, panel: NodeId) -> Option<NodeId> {
        self.roots.iter().find_map(|(node, r)| {
            let holds = r
                .menu
                .as_ref()
                .is_some_and(|b| b.state.level_of(panel).is_some())
                || r.titles
                    .iter()
                    .any(|t| t.menu.state.level_of(panel).is_some());
            holds.then_some(*node)
        })
    }
}
