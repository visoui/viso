//! A menu bar's state: which title the pointer and the keyboard are on,
//! which menu shows, and how the keys move between them.

use std::cell::Cell;
use std::rc::Rc;

use crate::adaptive::LayoutDirection;
use crate::mnemonic::Mnemonic;
use crate::{
    Access, DispatchPhase, EventCx, FocusChange, ImeEvent, Key, NodeId, PointerButtons,
    PointerPhase, StateId, StateValue, TextRequest, Vec2,
};

use super::state::{MenuState, Start};

/// One title of the bar.
pub struct Title {
    pub node: NodeId,
    /// The cell its highlighted look reads.
    pub lit: StateId,
    pub label: NodeId,
    pub request: TextRequest,
    pub mnemonic: Mnemonic,
    pub enabled: bool,
    pub menu: Rc<MenuState>,
}

/// A menu bar, shared by its handlers.
pub struct BarState {
    row: NodeId,
    titles: Vec<Title>,
    /// The menu that shows.
    open: Cell<Option<usize>>,
    /// Whether the bar has the keyboard or a menu of it shows.
    active: Cell<bool>,
    /// The title the keyboard is on while no menu shows.
    focus: Cell<Option<usize>>,
    /// The title the pointer is on.
    hovered: Cell<Option<usize>>,
    /// Where the focus was before the bar took it.
    before: Cell<Option<NodeId>>,
    /// Whether the titles show their access keys' cues.
    cues: Cell<bool>,
    /// Whether the keyboard brought the bar up, so its cues show.
    keyboard: Cell<bool>,
}

impl BarState {
    /// The state of the bar `row` showing `titles`, each title's menu
    /// joined to it.
    pub fn new(row: NodeId, titles: Vec<Title>) -> Rc<BarState> {
        let state = Rc::new(BarState {
            row,
            titles,
            open: Cell::new(None),
            active: Cell::new(false),
            focus: Cell::new(None),
            hovered: Cell::new(None),
            before: Cell::new(None),
            cues: Cell::new(false),
            keyboard: Cell::new(false),
        });
        for (index, t) in state.titles.iter().enumerate() {
            t.menu.join_bar(&state, index, t.node);
        }
        state
    }

    /// The bar's row.
    pub fn row(&self) -> NodeId {
        self.row
    }

    /// Its titles, in order.
    pub fn titles(&self) -> &[Title] {
        &self.titles
    }

    /// The menu that shows.
    pub fn open_menu(&self) -> Option<usize> {
        self.open.get()
    }

    /// Highlight the titles the pointer, the keyboard and the open menu are
    /// on, and no other.
    fn paint(&self, ev: &mut EventCx<'_>) {
        let open = self.open.get();
        let focus = self.focus.get().filter(|_| self.active.get());
        let hovered = self.hovered.get();
        for (i, t) in self.titles.iter().enumerate() {
            let on = Some(i) == open || Some(i) == focus || Some(i) == hovered;
            if matches!(ev.get(t.lit), Some(StateValue::Bool(was)) if was != on) {
                ev.set(t.lit, StateValue::Bool(on));
            }
        }
    }

    /// Show the titles' access keys underlined, or not.
    fn set_cues(&self, ev: &mut EventCx<'_>, cues: bool) {
        if self.cues.replace(cues) == cues {
            return;
        }
        for t in &self.titles {
            if t.mnemonic.key.is_some() {
                let mut request = t.request.clone();
                request.spans = t.mnemonic.cue(cues);
                ev.set_text(t.label, request);
            }
        }
    }

    /// The bar takes the keyboard or opens a menu: note where the focus was.
    fn enter(&self, ev: &mut EventCx<'_>, keyboard: bool) {
        if !self.active.replace(true) {
            let focused = ev.focused().filter(|&f| !ev.is_within(f, self.row));
            self.before.set(focused);
            self.keyboard.set(false);
        }
        if keyboard {
            self.keyboard.set(true);
        }
        self.set_cues(ev, self.keyboard.get() || ev.access_cues());
    }

    /// Alt alone or F10: the keyboard comes to the first title, or leaves.
    pub fn activate(&self, ev: &mut EventCx<'_>) {
        let Some(first) = self.step(None, true) else {
            return;
        };
        self.enter(ev, true);
        self.focus_title(ev, first);
    }

    /// Put the keyboard on title `index`, no menu showing.
    fn focus_title(&self, ev: &mut EventCx<'_>, index: usize) {
        self.focus.set(Some(index));
        ev.request_focus(self.titles[index].node);
        self.paint(ev);
    }

    /// The enabled title `forth` or back from `from`, wrapping; from none,
    /// the first or the last.
    fn step(&self, from: Option<usize>, forth: bool) -> Option<usize> {
        let n = self.titles.len();
        let enabled = |&i: &usize| self.titles[i].enabled;
        match from {
            None if forth => (0..n).find(enabled),
            None => (0..n).rev().find(enabled),
            Some(from) => (1..=n)
                .map(|k| {
                    if forth {
                        (from + k) % n
                    } else {
                        (from + n - k % n) % n
                    }
                })
                .find(enabled),
        }
    }

    /// Open menu `index`, the keyboard's first highlight at `start`, a
    /// pointer's press at `sweep`, closing the one that showed.
    pub fn open(
        &self,
        ev: &mut EventCx<'_>,
        index: usize,
        start: Option<Start>,
        sweep: Option<Vec2>,
        keyboard: bool,
    ) {
        let t = &self.titles[index];
        if !t.enabled || self.open.get() == Some(index) {
            return;
        }
        self.enter(ev, keyboard);
        if let Some(was) = self.open.get() {
            self.titles[was].menu.close(ev);
        }
        t.menu.open(ev, None, start, sweep);
        self.open.set(Some(index));
        self.focus.set(Some(index));
        self.paint(ev);
    }

    /// Menu `index` closed; the focus goes back to its title.
    pub fn closed(&self, ev: &mut EventCx<'_>, index: usize) {
        if self.open.get() == Some(index) {
            self.open.set(None);
            self.focus.set(Some(index));
            self.paint(ev);
        }
    }

    /// Left or Right in menu `from`: the menu beside it opens.
    pub fn cross(&self, ev: &mut EventCx<'_>, from: usize, forth: bool) {
        if let Some(next) = self.step(Some(from), forth)
            && next != from
        {
            self.open(ev, next, Some(Start::First), None, true);
        }
    }

    /// The bar lets go: its menu closes and the focus goes back to where it
    /// was before.
    pub fn leave(&self, ev: &mut EventCx<'_>) {
        if let Some(open) = self.open.get() {
            self.titles[open].menu.close(ev);
        }
        if !self.active.get() {
            return;
        }
        match self.before.take() {
            Some(back) => ev.request_focus(back),
            None => ev.clear_focus(),
        }
        self.release(ev);
    }

    /// The bar no longer has the keyboard.
    fn release(&self, ev: &mut EventCx<'_>) {
        self.active.set(false);
        self.keyboard.set(false);
        self.focus.set(None);
        self.before.set(None);
        self.set_cues(ev, ev.access_cues());
        self.paint(ev);
    }

    pub fn title_pointer(&self, ev: &mut EventCx<'_>, index: usize) {
        if ev.phase() == DispatchPhase::Capture {
            return;
        }
        let Some(p) = ev.pointer().copied() else {
            return;
        };
        match p.phase {
            PointerPhase::Enter => {
                self.hovered.set(Some(index));
                // With a menu showing, the pointer crossing a title opens its.
                if self.open.get().is_some_and(|open| open != index) {
                    self.open(ev, index, None, None, false);
                }
                self.paint(ev);
            }
            PointerPhase::Leave => {
                if self.hovered.get() == Some(index) {
                    self.hovered.set(None);
                }
                self.paint(ev);
            }
            PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
                if self.open.get() == Some(index) {
                    self.leave(ev);
                } else {
                    self.open(ev, index, None, Some(Vec2::new(p.x, p.y)), false);
                }
            }
            PointerPhase::Up if p.buttons.contains(PointerButtons::PRIMARY) => {
                self.titles[index].menu.anchor_release();
            }
            _ => {}
        }
    }

    /// A key-handler dispatch on title `index`: the keyboard is on it.
    pub fn title_key(&self, ev: &mut EventCx<'_>, index: usize) {
        if ev.access() == Some(Access::Key) {
            ev.stop_propagation();
            self.open(ev, index, Some(Start::First), None, true);
            return;
        }
        if ev.focused() != Some(self.titles[index].node) {
            return;
        }
        if let Some(ImeEvent::Commit { text }) = ev.ime() {
            // A letter while the keyboard is on the bar opens the menu whose
            // access key it is.
            let mut chars = text.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                let c = c.to_lowercase().next().unwrap_or(c);
                ev.stop_propagation();
                if let Some(hit) = (0..self.titles.len())
                    .find(|&i| self.titles[i].enabled && self.titles[i].mnemonic.char() == Some(c))
                {
                    self.open(ev, hit, Some(Start::First), None, true);
                }
            }
            return;
        }
        let Some(k) = ev.key().copied() else {
            return;
        };
        let rtl = ev.env().environment().layout_direction == LayoutDirection::Rtl;
        let (forth, back) = if rtl {
            (Key::Left, Key::Right)
        } else {
            (Key::Right, Key::Left)
        };
        let taken = matches!(
            k.key,
            Key::Down
                | Key::Up
                | Key::Enter
                | Key::Space
                | Key::Home
                | Key::End
                | Key::Escape
                | Key::Tab
        ) || k.key == forth
            || k.key == back;
        if !taken {
            return;
        }
        ev.stop_propagation();
        if !k.pressed {
            return;
        }
        match k.key {
            Key::Down | Key::Enter | Key::Space if !k.repeat => {
                self.open(ev, index, Some(Start::First), None, true);
            }
            Key::Up if !k.repeat => self.open(ev, index, Some(Start::Last), None, true),
            Key::Home => {
                if let Some(first) = self.step(None, true) {
                    self.focus_title(ev, first);
                }
            }
            Key::End => {
                if let Some(last) = self.step(None, false) {
                    self.focus_title(ev, last);
                }
            }
            Key::Escape | Key::Tab if !k.repeat => self.leave(ev),
            key if key == forth || key == back => {
                if let Some(next) = self.step(Some(index), key == forth) {
                    self.focus_title(ev, next);
                }
            }
            _ => {}
        }
    }

    /// A key-handler dispatch on the bar: Alt alone or F10, the cues, and
    /// the focus leaving it.
    pub fn bar_key(&self, ev: &mut EventCx<'_>) {
        match ev.access() {
            Some(Access::MenuBar) => {
                if self.active.get() {
                    self.leave(ev);
                } else {
                    self.activate(ev);
                }
                return;
            }
            Some(Access::Cues(cues)) => {
                self.set_cues(ev, cues || self.keyboard.get());
                return;
            }
            _ => {}
        }
        if ev.focus_change() == Some(FocusChange::Lost)
            && self.active.get()
            && self.open.get().is_none()
            && !ev.focused().is_some_and(|f| ev.is_within(f, self.row))
        {
            // The focus went elsewhere: the bar no longer has the keyboard.
            self.release(ev);
        }
    }
}
