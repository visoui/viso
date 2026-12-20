//! The terminal widget: a [`Terminal`] drawn a visible row at a time.
//!
//! The view is one focusable box clipping a content layer. Under the text
//! lies one drawing: a batch of quads holding every non-default background
//! (a run of cells of one color is one quad), the cursor and the
//! underlines and strikes. Over it each visible row is a box holding the
//! row's text: a run of cells the face draws a cell each is one text node,
//! colored by spans; a wide character, or one a fallback face would draw
//! off the grid, is a node alone, centered in its cells.
//!
//! Rows are known by their stamps ([`RowStamp`]): a row whose line and
//! version are the ones it drew keeps its nodes untouched; a row whose line
//! only moved (the screen scrolled) has its box moved, not its text shaped
//! again; only a changed line is shaped. A line feed at the bottom of a
//! full screen thus shapes one row and moves the rest.
//!
//! The wheel and a drag scroll through the scrollback, following the
//! pointer exactly: the rows move by the fraction of a line the pointer
//! did. Output while scrolled back keeps the lines in view where they are;
//! a key or text sent goes back to the bottom. On the alternate screen,
//! which has no scrollback, the wheel sends the arrow keys.
//!
//! Every write — output fed, a resize, a scroll, the focus — asks the next
//! structure pass to draw through one state cell; the pass draws what
//! changed. Semantics: a [`Role::TextField`] named by its label whose
//! value is the visible text.

use std::cell::{Cell as StdCell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use viso_render::{Quad, QuadBatch};
use viso_ui::{
    AbsoluteStyle, Border, BoxStyle, BuildCx, Component, Controls, CursorIcon, DispatchPhase,
    Drawing, EventCx, FocusChange, FontFamily, FontSize, FontSlant, FontWeight, Handle, ImeEvent,
    InputKind, LeafStyle, Length, LengthTerms, LiveRegion, NodeId, Notice, NoticeKinds,
    PointerButtons, PointerPhase, Primitive, Rect, Rgba, Role, Semantics, Sizing, SpanStyle,
    StateId, StateValue, StateWriter, StructureCx, TextAlign, TextEntryRequest, TextRequest,
    TextSpan, TextStyle, Vec2,
};

use crate::cell::{Cell, Flags};
use crate::grid::RowStamp;
use crate::keys::encode_key;
use crate::palette::Palette;
use crate::screen::{
    CursorShape, DEFAULT_COLS, DEFAULT_ROWS, DEFAULT_SCROLLBACK, Screen, Terminal, push_text,
};

/// The characters the cell is measured over.
const PROBE: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Characters past ASCII a run keeps on the grid when the face draws them
/// a cell each: Latin, Greek, Cyrillic, box drawing and blocks.
const GRID_PROBE: &str = "\u{e0}\u{e9}\u{f1}\u{f6}\u{df}\u{3b1}\u{3bb}\u{3a9}\u{436}\u{44f}\u{2500}\u{2502}\u{250c}\u{2518}\u{253c}\u{2588}\u{2591}\u{2580}";

/// What the view tells its owner the user sent.
type OnBytes = Box<dyn FnMut(&mut dyn StateWriter, &[u8])>;
/// What the view tells its owner when its grid takes a new size.
type OnSize = Box<dyn FnMut(&mut dyn StateWriter, usize, usize)>;
/// What the view tells its owner when the program sets the title.
type OnTitle = Box<dyn FnMut(&mut dyn StateWriter, &str)>;

/// A terminal view, to build. Construct one with [`terminal`].
pub struct TerminalView {
    cols: usize,
    rows: usize,
    fit: bool,
    scrollback: usize,
    palette: Palette,
    font_size: f32,
    line_height: f32,
    family: FontFamily,
    padding: f32,
    size: Sizing,
    label: String,
    live: LiveRegion,
    meta: bool,
    on_input: RefCell<Option<OnBytes>>,
    on_resize: RefCell<Option<OnSize>>,
    on_title: RefCell<Option<OnTitle>>,
    handle: Option<TerminalHandle>,
}

/// An 80 by 24 terminal view filling its parent, its grid following its
/// box, keeping 10 000 lines of scrollback.
pub fn terminal() -> TerminalView {
    TerminalView {
        cols: DEFAULT_COLS,
        rows: DEFAULT_ROWS,
        fit: true,
        scrollback: DEFAULT_SCROLLBACK,
        palette: Palette::default(),
        font_size: 13.0,
        line_height: 1.25,
        family: FontFamily::Monospace,
        padding: 4.0,
        size: Sizing::fill(),
        label: "Terminal".into(),
        live: LiveRegion::Off,
        meta: false,
        on_input: RefCell::new(None),
        on_resize: RefCell::new(None),
        on_title: RefCell::new(None),
        handle: None,
    }
}

impl TerminalView {
    /// Start `cols` by `rows`, and keep that size, rather than follow the
    /// box: [`TerminalHandle::resize`] changes it.
    pub fn grid(mut self, cols: usize, rows: usize) -> Self {
        self.cols = cols.max(1);
        self.rows = rows.max(1);
        self.fit = false;
        self
    }

    /// Make the grid as many cells as the box holds, again whenever it
    /// changes size (the default).
    pub fn fit(mut self, fit: bool) -> Self {
        self.fit = fit;
        self
    }

    /// Keep up to `lines` lines scrolled off the top.
    pub fn scrollback(mut self, lines: usize) -> Self {
        self.scrollback = lines;
        self
    }

    /// Draw in `palette`.
    pub fn palette(mut self, palette: Palette) -> Self {
        self.palette = palette;
        self
    }

    /// Text `size` dp tall.
    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = size.max(4.0);
        self
    }

    /// Rows `factor` times the font size apart.
    pub fn line_height(mut self, factor: f32) -> Self {
        self.line_height = factor.max(1.0);
        self
    }

    /// Draw in `family`, a monospace face.
    pub fn family(mut self, family: FontFamily) -> Self {
        self.family = family;
        self
    }

    /// Leave `dp` around the grid.
    pub fn padding(mut self, dp: f32) -> Self {
        self.padding = dp.max(0.0);
        self
    }

    /// Its size within its parent (default: fill it).
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Its accessible name (default "Terminal").
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Announce changes to the visible text as `live` says (default: not).
    pub fn live(mut self, live: LiveRegion) -> Self {
        self.live = live;
        self
    }

    /// Send `ESC` before a character typed with Alt, rather than leaving
    /// Alt to the system's input (default off).
    pub fn alt_sends_escape(mut self, on: bool) -> Self {
        self.meta = on;
        self
    }

    /// Hear the bytes the user sends — keys, typed text, pastes — and the
    /// replies to the program's queries, to write to the program.
    pub fn on_input(self, f: impl FnMut(&mut dyn StateWriter, &[u8]) + 'static) -> Self {
        *self.on_input.borrow_mut() = Some(Box::new(f));
        self
    }

    /// Hear the grid's new columns and rows whenever it fits a new box, to
    /// tell the program.
    pub fn on_resize(self, f: impl FnMut(&mut dyn StateWriter, usize, usize) + 'static) -> Self {
        *self.on_resize.borrow_mut() = Some(Box::new(f));
        self
    }

    /// Hear the window title each time the program sets it.
    pub fn on_title(self, f: impl FnMut(&mut dyn StateWriter, &str) + 'static) -> Self {
        *self.on_title.borrow_mut() = Some(Box::new(f));
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the view is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: TerminalHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the view into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> TerminalHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

viso_ui::control_handle! {
    /// A handle to a built terminal view: feed it the program's output,
    /// resize it, scroll it and read it.
    ///
    /// `Copy`, an id alone: [`TerminalView::build`] returns it, or mint one
    /// first with [`BuildCx::handle`] for closures declared before the
    /// view. Once the view is gone every call does nothing.
    pub struct TerminalHandle;
}

impl TerminalHandle {
    fn shared(self, cx: &(impl Controls + ?Sized)) -> Option<Rc<Shared>> {
        cx.control::<TerminalParts>(self.0).map(|p| Rc::clone(&p.0))
    }

    fn shared_mut(self, cx: &mut dyn StateWriter) -> Option<Rc<Shared>> {
        cx.controls()
            .get::<TerminalParts>(self.0)
            .map(|p| Rc::clone(&p.0))
    }

    /// Write `bytes`, the program's output, to the screen; replies to its
    /// queries go to `on_input`.
    pub fn feed(self, cx: &mut dyn StateWriter, bytes: &[u8]) {
        if let Some(shared) = self.shared_mut(cx) {
            shared.feed(cx, bytes);
        }
    }

    /// Make the grid `cols` by `rows`. A view that fits its box takes the
    /// box's size again when the box changes.
    pub fn resize(self, cx: &mut dyn StateWriter, cols: usize, rows: usize) {
        if let Some(shared) = self.shared_mut(cx) {
            shared.term.borrow_mut().resize(cols, rows);
            shared.bump(cx);
        }
    }

    /// Show the screen, scrolled back to no scrollback.
    pub fn scroll_to_bottom(self, cx: &mut dyn StateWriter) {
        if let Some(shared) = self.shared_mut(cx)
            && shared.scroll.get() != 0.0
        {
            shared.scroll.set(0.0);
            shared.bump(cx);
        }
    }

    /// Scroll `lines` lines back through the scrollback, forward when
    /// negative.
    pub fn scroll_lines(self, cx: &mut dyn StateWriter, lines: f32) {
        if let Some(shared) = self.shared_mut(cx) {
            let lh = shared.metrics.get().line;
            shared.scroll_by(cx, lines * lh);
        }
    }

    /// How many lines back through the scrollback it is scrolled.
    pub fn scrolled_lines(self, cx: &(impl Controls + ?Sized)) -> f32 {
        self.shared(cx).map_or(0.0, |s| {
            let lh = s.metrics.get().line;
            if lh > 0.0 { s.scroll.get() / lh } else { 0.0 }
        })
    }

    /// Drop the scrollback.
    pub fn clear_scrollback(self, cx: &mut dyn StateWriter) {
        if let Some(shared) = self.shared_mut(cx) {
            shared.term.borrow_mut().screen_mut().clear_scrollback();
            shared.scroll.set(0.0);
            shared.bump(cx);
        }
    }

    /// The window title the program last set.
    pub fn title(self, cx: &(impl Controls + ?Sized)) -> String {
        self.shared(cx)
            .map(|s| s.term.borrow().screen().title().to_owned())
            .unwrap_or_default()
    }

    /// The grid's columns and rows.
    pub fn grid_size(self, cx: &(impl Controls + ?Sized)) -> Option<(usize, usize)> {
        self.shared(cx).map(|s| {
            let t = s.term.borrow();
            (t.screen().cols(), t.screen().rows())
        })
    }

    /// Read the screen with `f`.
    pub fn with_screen<R>(
        self,
        cx: &(impl Controls + ?Sized),
        f: impl FnOnce(&Screen) -> R,
    ) -> Option<R> {
        self.shared(cx).map(|s| f(s.term.borrow().screen()))
    }

    /// Send `bytes` to the program through `on_input`, as if typed.
    pub fn send(self, cx: &mut dyn StateWriter, bytes: &[u8]) {
        if let Some(shared) = self.shared_mut(cx) {
            shared.emit(cx, bytes);
        }
    }
}

/// What a built view's handlers, hook and handle share.
struct TerminalParts(Rc<Shared>);

/// The measures the view draws by, in dp.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Metrics {
    font_size: f32,
    /// A cell's width and a row's height.
    cell: f32,
    line: f32,
    /// Whether the face draws Latin, Greek, Cyrillic and box drawing a cell
    /// each, so they run with ASCII.
    grid_wide: bool,
    pad: f32,
}

#[derive(Debug, Clone, Copy)]
struct Nodes {
    root: NodeId,
    content: NodeId,
    drawing: NodeId,
    probe: NodeId,
    grid_probe: NodeId,
    revision: StateId,
}

/// What a row box last drew: equal again, it draws as it is.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineKey {
    stamp: RowStamp,
    /// The column of a block cursor on it, whose character draws in the
    /// cursor's text color.
    cursor: Option<usize>,
    /// The revision of the measures.
    look: u32,
}

/// One text node of a row: a run, or a character alone in its cells.
#[derive(Debug, Clone, PartialEq)]
struct Seg {
    col: usize,
    /// The cells a character alone is centered in; `None` for a run.
    alone: Option<usize>,
    text: String,
    spans: Vec<TextSpan>,
}

/// A row box and what it shows.
#[derive(Debug)]
struct Slot {
    node: NodeId,
    key: Option<LineKey>,
    /// Which visible line it is at, `None` hidden.
    at: Option<usize>,
    segs: Vec<(NodeId, Seg)>,
    /// Whether this pass gave it a line.
    claimed: bool,
}

/// What the passes keep between them.
#[derive(Default)]
struct Draw {
    slots: Vec<Slot>,
    /// Each visible line's key this pass, and the row box that drew it.
    keys: Vec<Option<LineKey>>,
    owner: Vec<Option<usize>>,
    quads: Vec<Quad>,
    want: Vec<Seg>,
    /// What the quads were drawn from.
    quads_key: Option<QuadsKey>,
    /// The visible text an assistive technology last read.
    value: String,
    scratch: String,
    look: u32,
    metrics: Option<Metrics>,
    /// The content's translate last set.
    shift: Option<Vec2>,
    caret: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq)]
struct QuadsKey {
    lines: Vec<LineKey>,
    /// The cursor's line, column, shape and whether it is on a wide
    /// character.
    cursor: Option<(usize, usize, CursorShape, bool)>,
    focused: bool,
}

struct Shared {
    term: RefCell<Terminal>,
    palette: Palette,
    family: FontFamily,
    font_size: f32,
    line_factor: f32,
    padding: f32,
    fit: bool,
    meta: bool,
    label: String,
    live: LiveRegion,
    metrics: StdCell<Metrics>,
    nodes: StdCell<Option<Nodes>>,
    revision: StdCell<i32>,
    /// How far back from the bottom it is scrolled, in dp.
    scroll: StdCell<f32>,
    /// The wheel's travel not yet sent as arrows on the alternate screen.
    wheel_rest: StdCell<f32>,
    box_size: StdCell<Vec2>,
    focused: StdCell<bool>,
    /// The scrollback's push count the last pass saw.
    seen_pushed: StdCell<u64>,
    seen_title: StdCell<u64>,
    draw: RefCell<Draw>,
    on_input: RefCell<Option<OnBytes>>,
    outbox: RefCell<Vec<u8>>,
    /// The buffer the outbox is sent from, kept for its storage.
    sending: RefCell<Vec<u8>>,
    on_resize: RefCell<Option<OnSize>>,
    on_title: RefCell<Option<OnTitle>>,
    /// Text arriving after a key sent with Alt is that key's, already sent.
    swallow_text: StdCell<bool>,
}

impl Shared {
    /// Asks the next structure pass to draw.
    fn bump(&self, cx: &mut (impl StateWriter + ?Sized)) {
        if let Some(nodes) = self.nodes.get() {
            let n = self.revision.get().wrapping_add(1);
            self.revision.set(n);
            cx.set(nodes.revision, StateValue::Int(n));
        }
    }

    fn feed(&self, cx: &mut dyn StateWriter, bytes: &[u8]) {
        let title = {
            let mut term = self.term.borrow_mut();
            term.feed(bytes);
            let screen = term.screen_mut();
            if !screen.responses().is_empty() {
                self.outbox
                    .borrow_mut()
                    .extend_from_slice(screen.responses());
                screen.clear_responses();
            }
            let revision = screen.title_revision();
            (revision != self.seen_title.get()).then(|| {
                self.seen_title.set(revision);
                screen.title().to_owned()
            })
        };
        self.bump(cx);
        if let Some(title) = title
            && let Ok(mut f) = self.on_title.try_borrow_mut()
            && let Some(f) = f.as_mut()
        {
            f(cx, &title);
        }
        self.flush(cx);
    }

    /// Sends `bytes` to `on_input`.
    fn emit(&self, cx: &mut dyn StateWriter, bytes: &[u8]) {
        self.outbox.borrow_mut().extend_from_slice(bytes);
        self.flush(cx);
    }

    /// Sends what waits to `on_input`, unless it is running: then it sends
    /// it once done.
    fn flush(&self, cx: &mut dyn StateWriter) {
        if self.outbox.borrow().is_empty() {
            return;
        }
        let Ok(mut f) = self.on_input.try_borrow_mut() else {
            return;
        };
        let mut sending = std::mem::take(&mut *self.sending.borrow_mut());
        loop {
            std::mem::swap(&mut sending, &mut *self.outbox.borrow_mut());
            if sending.is_empty() {
                break;
            }
            if let Some(f) = f.as_mut() {
                f(cx, &sending);
            }
            sending.clear();
        }
        *self.sending.borrow_mut() = sending;
    }

    /// The most it scrolls back, in dp.
    fn max_scroll(&self) -> f32 {
        let term = self.term.borrow();
        let screen = term.screen();
        if screen.is_alternate() {
            0.0
        } else {
            screen.scrollback_len() as f32 * self.metrics.get().line
        }
    }

    fn scroll_by(&self, cx: &mut (impl StateWriter + ?Sized), dy: f32) {
        let to = (self.scroll.get() + dy).clamp(0.0, self.max_scroll());
        if to != self.scroll.get() {
            self.scroll.set(to);
            self.bump(cx);
        }
    }

    fn text_request(&self, m: &Metrics, seg: &Seg) -> TextRequest {
        TextRequest {
            text: seg.text.clone(),
            font_size: FontSize::Fixed(m.font_size),
            color: self.palette.foreground,
            soft_wrap: false,
            locale: None,
            style: TextStyle {
                family: Some(self.family.clone()),
                line_height: Some(LengthTerms::dp(m.line)),
                align: if seg.alone.is_some() {
                    TextAlign::Center
                } else {
                    TextAlign::Start
                },
                ..TextStyle::default()
            },
            spans: seg.spans.clone(),
        }
    }
}

impl Component for TerminalView {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let line = (self.font_size * self.line_height).round().max(1.0);
        let shared = Rc::new(Shared {
            term: RefCell::new(Terminal::new(self.cols, self.rows, self.scrollback)),
            palette: self.palette.clone(),
            family: self.family.clone(),
            font_size: self.font_size,
            line_factor: self.line_height,
            padding: self.padding,
            fit: self.fit,
            meta: self.meta,
            label: self.label.clone(),
            live: self.live,
            metrics: StdCell::new(Metrics {
                font_size: self.font_size,
                // Until the probe is shaped.
                cell: (self.font_size * 0.6).round().max(1.0),
                line,
                grid_wide: true,
                pad: self.padding,
            }),
            nodes: StdCell::new(None),
            revision: StdCell::new(0),
            scroll: StdCell::new(0.0),
            wheel_rest: StdCell::new(0.0),
            box_size: StdCell::new(Vec2::ZERO),
            focused: StdCell::new(false),
            seen_pushed: StdCell::new(0),
            seen_title: StdCell::new(0),
            draw: RefCell::new(Draw::default()),
            on_input: RefCell::new(self.on_input.borrow_mut().take()),
            outbox: RefCell::new(Vec::new()),
            sending: RefCell::new(Vec::new()),
            on_resize: RefCell::new(self.on_resize.borrow_mut().take()),
            on_title: RefCell::new(self.on_title.borrow_mut().take()),
            swallow_text: StdCell::new(false),
        });
        let revision = cx.state(StateValue::Int(0));
        let mut parts = None;
        let root = cx.absolute(
            AbsoluteStyle {
                size: self.size,
                style: BoxStyle::solid(self.palette.background),
                ..AbsoluteStyle::default()
            },
            |cx| {
                // The cell's measure: runs of the face's characters in
                // scroll boxes given no room.
                let mut probes = None;
                cx.absolute(
                    AbsoluteStyle {
                        size: Sizing::fixed(0.0, 0.0),
                        ..AbsoluteStyle::default()
                    },
                    |cx| {
                        probes = Some((
                            probe_box(&shared, cx, PROBE),
                            probe_box(&shared, cx, GRID_PROBE),
                        ));
                    },
                );
                let mut drawing = None;
                let content = cx.absolute(AbsoluteStyle::default(), |cx| {
                    drawing = Some(cx.drawing(Sizing::fill(), empty_drawing()).id());
                });
                parts = probes.zip(drawing).map(|(p, d)| (content, p, d));
            },
        );
        let Some((content, (probe, grid_probe), drawing)) = parts else {
            return;
        };
        let root_id = root.id();
        shared.nodes.set(Some(Nodes {
            root: root_id,
            content: content.id(),
            drawing,
            probe: probe.id(),
            grid_probe: grid_probe.id(),
            revision,
        }));
        cx.clip(root, true);
        cx.focusable(root, true);
        cx.takes_wheel(root, true);
        cx.draggable(root, true);
        cx.cursor(root, CursorIcon::Text);
        cx.semantics(
            root,
            Semantics::role(Role::TextField)
                .with_label(self.label.clone())
                .with_live(self.live),
        );
        // The rows' text is the root's value, not nodes of its own.
        cx.semantics(content, Semantics::role(Role::Group).with_hidden(true));
        let keys = Rc::clone(&shared);
        cx.on_key(root, move |ev| on_key(&keys, ev));
        let pointer = Rc::clone(&shared);
        cx.on_pointer(root, move |ev| on_pointer(&pointer, ev));
        let sized = Rc::clone(&shared);
        cx.watch(
            root,
            NoticeKinds::SIZE,
            Box::new(move |notice, states| {
                if let Notice::Size(size) = *notice
                    && sized.box_size.get() != size
                {
                    sized.box_size.set(size);
                    sized.bump(states);
                }
            }),
        );
        for p in [probe, grid_probe] {
            let measure = Rc::clone(&shared);
            cx.watch(
                p,
                NoticeKinds::SCROLL,
                Box::new(move |notice, states| {
                    if let Notice::Scroll { .. } = notice {
                        measure.bump(states);
                    }
                }),
            );
        }
        let hook = Rc::clone(&shared);
        cx.structure(|s| {
            update(&shared, s);
            s.store
                .add_structure_hook(root_id, [revision], move |s, _| {
                    if s.store.arena().is_live(root_id) {
                        update(&hook, s);
                    }
                });
        });
        if let Some(bound) = self.handle {
            cx.bind_control(bound.0, root_id, Rc::new(TerminalParts(Rc::clone(&shared))));
        }
    }
}

/// A drawing of nothing.
fn empty_drawing() -> Drawing {
    Drawing::new(Vec::<Primitive>::new(), Vec2::ZERO)
}

/// A run of `text` in the view's face, in a scroll box whose extent is the
/// run's width.
fn probe_box(shared: &Shared, cx: &mut BuildCx<'_>, text: &str) -> Handle {
    let m = shared.metrics.get();
    cx.scroll(
        viso_ui::ScrollStyle {
            axis: viso_ui::Axis::Row,
            size: Sizing::fixed(1.0, 1.0),
            bars: viso_ui::scroll_bar::ScrollBars::Hidden,
            ..viso_ui::ScrollStyle::default()
        },
        |cx| {
            let leaf = cx.leaf(LeafStyle {
                size: Sizing {
                    width: Length::MaxContent,
                    height: Length::Fixed(m.line),
                },
                style: BoxStyle::NONE,
            });
            let seg = Seg {
                col: 0,
                alone: None,
                text: text.into(),
                spans: Vec::new(),
            };
            cx.text_request(leaf, shared.text_request(&m, &seg));
            cx.semantics(leaf, Semantics::role(Role::Label).with_hidden(true));
        },
    )
}

// --- input -----------------------------------------------------------------

fn on_key(shared: &Rc<Shared>, ev: &mut EventCx<'_>) {
    let own = ev.node().is_some() && ev.focused() == ev.node();
    if let Some(change) = ev.focus_change() {
        let gained = change == FocusChange::Gained && own;
        if gained != shared.focused.get() {
            shared.focused.set(gained);
            shared.bump(ev);
            if shared.term.borrow().screen().modes().focus_events {
                shared.emit(ev, if gained { b"\x1b[I" } else { b"\x1b[O" });
            }
        }
        return;
    }
    if !own {
        return;
    }
    if let Some(ime) = ev.ime() {
        let text = match ime {
            ImeEvent::Commit { text } => Some(text.clone()),
            ImeEvent::Paste { text } => {
                let text = text.clone();
                paste(shared, ev, &text);
                None
            }
            ImeEvent::Preedit { .. } | ImeEvent::Edit(_) => None,
        };
        if let Some(text) = text {
            // Keys that are controls come as keys.
            let swallow = shared.swallow_text.replace(false);
            if !swallow && !text.chars().all(char::is_control) {
                let mut bytes = Vec::with_capacity(text.len());
                for c in text.chars().filter(|c| !c.is_control()) {
                    let mut buf = [0u8; 4];
                    bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                }
                typed(shared, ev, &bytes);
            }
        }
        ev.stop_propagation();
        return;
    }
    if let Some(data) = ev.pasted() {
        if let Some(text) = data.text.clone() {
            paste(shared, ev, &text);
        }
        ev.stop_propagation();
        return;
    }
    let Some(key) = ev.key().copied() else {
        return;
    };
    if !key.pressed {
        return;
    }
    shared.swallow_text.set(false);
    let modes = shared.term.borrow().screen().modes();
    let mut bytes = Vec::new();
    if encode_key(&key, modes, shared.meta, &mut bytes) {
        if key.modifiers.alt && !key.modifiers.control && key.logical.is_some() {
            shared.swallow_text.set(true);
        }
        typed(shared, ev, &bytes);
        ev.stop_propagation();
    }
}

/// Sends what the user typed, back at the bottom.
fn typed(shared: &Shared, ev: &mut EventCx<'_>, bytes: &[u8]) {
    if shared.scroll.get() != 0.0 {
        shared.scroll.set(0.0);
        shared.bump(ev);
    }
    shared.emit(ev, bytes);
}

/// Sends pasted `text`, bracketed when the program asked.
fn paste(shared: &Shared, ev: &mut EventCx<'_>, text: &str) {
    let bracketed = shared.term.borrow().screen().modes().bracketed_paste;
    let mut bytes = Vec::with_capacity(text.len() + 12);
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    // Line ends go as carriage returns, as Enter sends; an end marker
    // inside the text could end the bracket early, so it goes.
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => bytes.push(b'\r'),
            '\x1b' if bracketed => {}
            c => {
                let mut buf = [0u8; 4];
                bytes.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    typed(shared, ev, &bytes);
}

fn on_pointer(shared: &Rc<Shared>, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(nodes) = shared.nodes.get() else {
        return;
    };
    let lh = shared.metrics.get().line;
    if let Some(w) = ev.wheel() {
        let alternate = shared.term.borrow().screen().is_alternate();
        if alternate {
            // No scrollback: the wheel moves the program's cursor.
            let rest = shared.wheel_rest.get() + w.delta.y;
            let lines = (rest / lh).trunc();
            shared.wheel_rest.set(rest - lines * lh);
            if lines != 0.0 {
                let app = shared.term.borrow().screen().modes().app_cursor;
                let arrow: &[u8] = match (lines > 0.0, app) {
                    (true, false) => b"\x1b[B",
                    (true, true) => b"\x1bOB",
                    (false, false) => b"\x1b[A",
                    (false, true) => b"\x1bOA",
                };
                let mut bytes = Vec::new();
                for _ in 0..lines.abs() as usize {
                    bytes.extend_from_slice(arrow);
                }
                shared.emit(ev, &bytes);
            }
        } else {
            // Positive reveals what lies further down: toward the bottom.
            shared.scroll_by(ev, -w.delta.y);
        }
        ev.stop_propagation();
        return;
    }
    if let Some(d) = ev.drag() {
        // The rows follow the pointer: down reveals the lines above.
        shared.scroll_by(ev, d.delta.y);
        return;
    }
    if let Some(p) = ev.pointer().copied()
        && p.phase == PointerPhase::Down
        && p.buttons.contains(PointerButtons::PRIMARY)
    {
        ev.request_focus(nodes.root);
    }
}

// --- drawing ---------------------------------------------------------------

/// Where a visible line comes from.
#[derive(Debug, Clone, Copy)]
enum Source {
    History(usize),
    Screen(usize),
}

fn cells_of(screen: &Screen, source: Source) -> (&[Cell], RowStamp) {
    match source {
        Source::History(i) => match screen.scrollback_line(i) {
            Some(line) => (line.cells(), line.stamp()),
            None => (&[], RowStamp::default()),
        },
        Source::Screen(r) => (screen.row(r), screen.row_stamp(r)),
    }
}

/// Draws what changed since the last pass.
fn update(shared: &Rc<Shared>, s: &mut StructureCx<'_>) {
    let Some(nodes) = shared.nodes.get() else {
        return;
    };
    let mut m = shared.metrics.get();
    let cell = s.store.content(nodes.probe).x / PROBE.len() as f32;
    let grid = s.store.content(nodes.grid_probe).x / GRID_PROBE.chars().count() as f32;
    if cell > 0.0 {
        m.cell = cell;
        m.grid_wide = grid <= 0.0 || (grid - cell).abs() <= cell * 0.01;
    }
    m.line = (shared.font_size * shared.line_factor).round().max(1.0);
    m.pad = shared.padding;
    shared.metrics.set(m);
    // The grid as large as the box holds.
    let mut resized = None;
    let size = shared.box_size.get();
    if shared.fit && size.x > 0.0 && size.y > 0.0 {
        let cols = (((size.x - 2.0 * m.pad) / m.cell).floor() as usize).max(2);
        let rows = (((size.y - 2.0 * m.pad) / m.line).floor() as usize).max(1);
        let mut term = shared.term.borrow_mut();
        let screen = term.screen();
        if (screen.cols(), screen.rows()) != (cols, rows) {
            term.resize(cols, rows);
            resized = Some((cols, rows));
        }
    }
    {
        let mut draw = shared.draw.borrow_mut();
        let mut term = shared.term.borrow_mut();
        draw_screen(shared, &mut draw, term.screen(), s, nodes, m);
        term.screen_mut().mark_drawn();
    }
    if let Some((cols, rows)) = resized
        && let Ok(mut f) = shared.on_resize.try_borrow_mut()
        && let Some(f) = f.as_mut()
    {
        f(s.states, cols, rows);
    }
}

fn draw_screen(
    shared: &Shared,
    draw: &mut Draw,
    screen: &Screen,
    s: &mut StructureCx<'_>,
    nodes: Nodes,
    m: Metrics,
) {
    if draw.metrics != Some(m) {
        let line_changed = draw.metrics.is_none_or(|old| old.line != m.line);
        draw.metrics = Some(m);
        draw.look = draw.look.wrapping_add(1);
        if line_changed {
            for slot in &draw.slots {
                s.store.set_fixed_size(slot.node, row_size(m));
            }
        }
    }
    let lh = m.line;
    let rows = screen.rows();
    let history = screen.scrollback_len();
    // Lines kept in view while scrolled back as output pushes more.
    let pushed = screen.scrollback_pushed();
    let grew = pushed.saturating_sub(shared.seen_pushed.get());
    shared.seen_pushed.set(pushed);
    let max = if screen.is_alternate() {
        0.0
    } else {
        history as f32 * lh
    };
    let mut scroll = shared.scroll.get();
    if scroll > 0.0 {
        scroll += grew as f32 * lh;
    }
    let scroll = scroll.clamp(0.0, max);
    shared.scroll.set(scroll);
    // The visible lines: from history line `top` down, shifted up by the
    // fraction of a line scrolled.
    let (first, frac) = if screen.is_alternate() {
        (history, 0.0)
    } else {
        let t = history as f32 - scroll / lh;
        let first = t.floor().max(0.0);
        (first as usize, t - first)
    };
    let count = rows + usize::from(frac > 0.001);
    let shift = Vec2 {
        x: m.pad,
        y: m.pad - frac * lh,
    };
    if draw.shift != Some(shift) {
        draw.shift = Some(shift);
        s.store.set_translate(nodes.content, shift);
    }
    let source = |k: usize| -> Option<Source> {
        let at = first + k;
        if at < history {
            Some(Source::History(at))
        } else if at - history < rows {
            Some(Source::Screen(at - history))
        } else {
            None
        }
    };
    let focused = shared.focused.get();
    let cursor = screen.cursor();
    let cursor_line = (screen.cursor_visible() && history + cursor.row >= first)
        .then(|| history + cursor.row - first)
        .filter(|&k| k < count);
    let block_text = focused && screen.cursor_shape() == CursorShape::Block;
    let mut keys = std::mem::take(&mut draw.keys);
    keys.clear();
    for k in 0..count {
        let key = source(k).map(|src| LineKey {
            stamp: cells_of(screen, src).1,
            cursor: (block_text && cursor_line == Some(k)).then_some(cursor.col),
            look: draw.look,
        });
        keys.push(key);
    }
    // Each line to a row box: the one that drew it if any, else a free one.
    for slot in &mut draw.slots {
        slot.claimed = false;
    }
    let mut owner = std::mem::take(&mut draw.owner);
    owner.clear();
    owner.resize(count, None);
    for (k, key) in keys.iter().enumerate() {
        let Some(key) = key else { continue };
        if let Some(i) = draw
            .slots
            .iter()
            .position(|slot| !slot.claimed && slot.key.is_some_and(|d| d.stamp.id == key.stamp.id))
        {
            draw.slots[i].claimed = true;
            owner[k] = Some(i);
        }
    }
    let mut changed_text = false;
    let mut free = 0;
    for k in 0..count {
        let Some(key) = keys[k] else { continue };
        let i = match owner[k] {
            Some(i) => i,
            None => {
                while free < draw.slots.len() && draw.slots[free].claimed {
                    free += 1;
                }
                if free == draw.slots.len() {
                    let node = new_row(s, nodes.content, m);
                    draw.slots.push(Slot {
                        node,
                        key: None,
                        at: None,
                        segs: Vec::new(),
                        claimed: false,
                    });
                }
                draw.slots[free].claimed = true;
                free
            }
        };
        let slot = &mut draw.slots[i];
        if slot.at != Some(k) {
            if slot.at.is_none() {
                s.store.set_hidden(slot.node, false);
            }
            slot.at = Some(k);
            s.store.set_translate(
                slot.node,
                Vec2 {
                    x: 0.0,
                    y: k as f32 * lh,
                },
            );
        }
        if slot.key != Some(key) {
            slot.key = Some(key);
            let (cells, _) = cells_of(screen, source(k).unwrap_or(Source::Screen(0)));
            let mut want = std::mem::take(&mut draw.want);
            segments(cells, key.cursor, &shared.palette, m, &mut want);
            let slot = &mut draw.slots[i];
            sync_segs(shared, s, slot, &mut want, m);
            draw.want = want;
            changed_text = true;
        }
    }
    for slot in &mut draw.slots {
        if !slot.claimed && slot.at.is_some() {
            slot.at = None;
            slot.key = None;
            s.store.set_hidden(slot.node, true);
        }
    }
    // Backgrounds, decorations and the cursor.
    let cursor_box = cursor_line.map(|k| {
        let wide = matches!(source(k), Some(Source::Screen(r))
            if screen.row(r).get(cursor.col).is_some_and(|c| c.flags().contains(Flags::WIDE)));
        (k, cursor.col, screen.cursor_shape(), wide)
    });
    let lines = || keys.iter().map(|k| k.unwrap_or(NO_LINE));
    let same = draw.quads_key.as_ref().is_some_and(|q| {
        q.cursor == cursor_box && q.focused == focused && q.lines.iter().copied().eq(lines())
    });
    if !same {
        draw.quads.clear();
        for k in 0..count {
            if let Some(src) = source(k) {
                let (cells, _) = cells_of(screen, src);
                line_quads(cells, k, &shared.palette, m, &mut draw.quads);
            }
        }
        if let Some((k, col, shape, wide)) = cursor_box {
            cursor_quad(
                k,
                col,
                shape,
                wide,
                focused,
                &shared.palette,
                m,
                &mut draw.quads,
            );
        }
        let batch = QuadBatch::new(Arc::<[Quad]>::from(draw.quads.as_slice()));
        s.store.set_drawing(
            nodes.drawing,
            Drawing::new(vec![Primitive::Quads(batch)], Vec2::ZERO),
        );
        let key = draw.quads_key.get_or_insert_with(|| QuadsKey {
            lines: Vec::new(),
            cursor: None,
            focused: false,
        });
        key.lines.clear();
        key.lines.extend(lines());
        key.cursor = cursor_box;
        key.focused = focused;
    }
    // What an assistive technology reads, and where an input method goes.
    if changed_text {
        let mut value = std::mem::take(&mut draw.scratch);
        value.clear();
        for k in 0..count {
            if let Some(src) = source(k) {
                if k > 0 {
                    value.push('\n');
                }
                push_text(cells_of(screen, src).0, &mut value);
            }
        }
        let trimmed = value.trim_end_matches('\n').len();
        value.truncate(trimmed);
        if value != draw.value {
            s.store.set_semantics(
                nodes.root,
                Semantics::role(Role::TextField)
                    .with_label(shared.label.clone())
                    .with_value(value.clone())
                    .with_live(shared.live),
            );
            std::mem::swap(&mut draw.value, &mut value);
        }
        draw.scratch = value;
    }
    let caret = Rect {
        x: m.pad + cursor.col as f32 * m.cell,
        y: m.pad + (history + cursor.row) as f32 * lh - (first as f32 + frac) * lh,
        w: m.cell,
        h: lh,
    };
    if draw.caret != Some(caret) {
        draw.caret = Some(caret);
        s.store.set_text_entry(
            nodes.root,
            Some(TextEntryRequest {
                caret,
                kind: InputKind::Text,
                multiline: true,
            }),
        );
    }
    draw.keys = keys;
    draw.owner = owner;
}

/// The key of a visible line past the end of the screen.
const NO_LINE: LineKey = LineKey {
    stamp: RowStamp {
        id: u64::MAX,
        version: 0,
    },
    cursor: None,
    look: 0,
};

fn row_size(m: Metrics) -> Sizing {
    Sizing {
        width: Length::fill(),
        height: Length::Fixed(m.line),
    }
}

/// A new row box under `content`.
fn new_row(s: &mut StructureCx<'_>, content: NodeId, m: Metrics) -> NodeId {
    let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, content);
    let node = cx
        .absolute(
            AbsoluteStyle {
                size: row_size(m),
                ..AbsoluteStyle::default()
            },
            |_| {},
        )
        .id();
    s.store.set_hittable(node, false);
    // A node a hook adds is laid out once its parent is.
    s.store.mark_dirty(content, viso_ui::DirtyClass::LAYOUT);
    node
}

/// The style a character draws in: its ink, bold, italic.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ink {
    color: Rgba,
    bold: bool,
    italic: bool,
}

impl Ink {
    fn span(self, range: std::ops::Range<usize>) -> TextSpan {
        TextSpan {
            range,
            style: SpanStyle {
                color: Some(self.color),
                weight: self.bold.then_some(FontWeight::BOLD),
                slant: self.italic.then_some(FontSlant::Italic),
                ..SpanStyle::default()
            },
        }
    }
}

/// Whether `c` runs with ASCII on the grid: it does when the face draws it
/// a cell wide, which `grid_wide` says of Latin, Greek, Cyrillic and box
/// drawing.
fn on_grid(c: char, grid_wide: bool) -> bool {
    let c = c as u32;
    c < 0x80
        || grid_wide
            && ((0xa0..0x250).contains(&c)
                || (0x370..0x500).contains(&c)
                || (0x2500..0x25a0).contains(&c))
}

/// The text nodes `cells` draw as, into `out`: runs on the grid, and the
/// characters off it side by side as one text, each held to its cells.
fn segments(
    cells: &[Cell],
    cursor: Option<usize>,
    palette: &Palette,
    m: Metrics,
    out: &mut Vec<Seg>,
) {
    let grid_wide = m.grid_wide;
    out.clear();
    let end = cells
        .iter()
        .rposition(|c| !c.is_char(' ') && !c.flags().contains(Flags::HIDDEN))
        .map_or(0, |i| i + 1)
        .max(cursor.map_or(0, |c| (c + 1).min(cells.len())));
    let default = Ink {
        color: palette.foreground,
        bold: false,
        italic: false,
    };
    let mut run: Option<(Seg, Ink, usize)> = None;
    let close = |run: &mut Option<(Seg, Ink, usize)>, out: &mut Vec<Seg>| {
        if let Some((mut seg, ink, start)) = run.take() {
            let len = seg.text.trim_end_matches(' ').len();
            seg.text.truncate(len);
            if ink != default && start < len {
                seg.spans.push(ink.span(start..len));
            }
            seg.spans.retain(|s| s.range.start < len);
            for span in &mut seg.spans {
                span.range.end = span.range.end.min(len);
            }
            if !seg.text.is_empty() {
                out.push(seg);
            }
        }
    };
    // The characters off the grid gathered, and the column after them.
    let mut held: Option<(Seg, usize)> = None;
    let hold = |held: &mut Option<(Seg, usize)>, out: &mut Vec<Seg>| {
        if let Some((seg, _)) = held.take() {
            out.push(seg);
        }
    };
    for (col, cell) in cells[..end].iter().enumerate() {
        if cell.flags().contains(Flags::SPACER) {
            continue;
        }
        let ch = if cell.flags().contains(Flags::HIDDEN) {
            ' '
        } else {
            cell.ch()
        };
        let ink = Ink {
            color: if cursor == Some(col) {
                palette.cursor_text
            } else {
                palette.resolve(cell).0
            },
            bold: cell.flags().contains(Flags::BOLD),
            italic: cell.flags().contains(Flags::ITALIC),
        };
        let wide = cell.flags().contains(Flags::WIDE);
        if wide || !on_grid(ch, grid_wide) {
            close(&mut run, out);
            let cells = if wide { 2 } else { 1 };
            if held.as_ref().is_some_and(|h| h.1 != col) {
                hold(&mut held, out);
            }
            let (seg, next) = held.get_or_insert_with(|| {
                (
                    Seg {
                        col,
                        alone: None,
                        text: String::new(),
                        spans: Vec::new(),
                    },
                    col,
                )
            });
            let at = seg.text.len();
            seg.text.push(ch);
            let mut style = if ink == default {
                SpanStyle::default()
            } else {
                ink.span(0..0).style
            };
            style.cell = Some(cells as f32 * m.cell);
            match seg.spans.last_mut() {
                Some(last) if last.range.end == at && last.style == style => {
                    last.range.end = seg.text.len();
                }
                _ => seg.spans.push(TextSpan {
                    range: at..seg.text.len(),
                    style,
                }),
            }
            *next = col + cells;
            continue;
        }
        hold(&mut held, out);
        match &mut run {
            None if ch == ' ' && cursor != Some(col) => {}
            None => {
                run = Some((
                    Seg {
                        col,
                        alone: None,
                        text: String::new(),
                        spans: Vec::new(),
                    },
                    ink,
                    0,
                ));
                if let Some((seg, _, _)) = &mut run {
                    seg.text.push(ch);
                }
            }
            Some((seg, current, start)) => {
                // A space's color shows nothing: it keeps the span going.
                if ch != ' ' && ink != *current {
                    let at = seg.text.len();
                    if *current != default && *start < at {
                        seg.spans.push(current.span(*start..at));
                    }
                    *current = ink;
                    *start = at;
                }
                seg.text.push(ch);
            }
        }
    }
    close(&mut run, out);
    hold(&mut held, out);
}

/// Makes the text nodes of `slot` draw `want`, reusing the ones there.
fn sync_segs(
    shared: &Shared,
    s: &mut StructureCx<'_>,
    slot: &mut Slot,
    want: &mut Vec<Seg>,
    m: Metrics,
) {
    let size = |seg: &Seg| Sizing {
        width: seg.alone.map_or(Length::MaxContent, |cells| {
            Length::Fixed(cells as f32 * m.cell)
        }),
        height: Length::Fixed(m.line),
    };
    let mut added = false;
    let mut i = 0;
    for seg in want.drain(..) {
        let x = seg.col as f32 * m.cell;
        if i < slot.segs.len() {
            let (node, old) = &mut slot.segs[i];
            if old.alone != seg.alone {
                s.store.set_fixed_size(*node, size(&seg));
            }
            if old.text != seg.text || old.spans != seg.spans || old.alone != seg.alone {
                s.store.set_text(*node, shared.text_request(&m, &seg));
            }
            if old.col != seg.col {
                s.store.set_translate(*node, Vec2 { x, y: 0.0 });
            }
            *old = seg;
        } else {
            let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, slot.node);
            let leaf = cx.leaf(LeafStyle {
                size: size(&seg),
                style: BoxStyle::NONE,
            });
            cx.text_request(leaf, shared.text_request(&m, &seg));
            let node = leaf.id();
            s.store.set_hittable(node, false);
            s.store.set_translate(node, Vec2 { x, y: 0.0 });
            slot.segs.push((node, seg));
            added = true;
        }
        i += 1;
    }
    if added {
        s.store.mark_dirty(slot.node, viso_ui::DirtyClass::LAYOUT);
    }
    if i < slot.segs.len() {
        let mut freed = Vec::new();
        for (node, _) in slot.segs.drain(i..) {
            s.store.free_tree(node, s.effects, &mut freed);
        }
    }
}

fn quad(x: f32, y: f32, w: f32, h: f32, color: Rgba) -> Quad {
    Quad {
        rect: Rect { x, y, w, h },
        color,
        radius: 0.0,
        border: Border::NONE,
    }
}

/// The quads of visible line `k`: its backgrounds in runs, then its
/// underlines and strikes.
fn line_quads(cells: &[Cell], k: usize, palette: &Palette, m: Metrics, out: &mut Vec<Quad>) {
    let y = k as f32 * m.line;
    let mut run: Option<(usize, Rgba)> = None;
    let flush_bg = |run: &mut Option<(usize, Rgba)>, end: usize, out: &mut Vec<Quad>| {
        if let Some((start, color)) = run.take() {
            out.push(quad(
                start as f32 * m.cell,
                y,
                (end - start) as f32 * m.cell,
                m.line,
                color,
            ));
        }
    };
    let mut any_line = false;
    for (col, cell) in cells.iter().enumerate() {
        any_line |= cell.flags().intersects(
            Flags::UNDERLINE
                .with(Flags::DOUBLE_UNDERLINE)
                .with(Flags::STRIKE),
        );
        let (_, fill) = palette.resolve(cell);
        match (fill, run) {
            (Some(color), Some((_, current))) if color == current => {}
            (Some(color), _) => {
                flush_bg(&mut run, col, out);
                run = Some((col, color));
            }
            (None, _) => flush_bg(&mut run, col, out),
        }
    }
    flush_bg(&mut run, cells.len(), out);
    if !any_line {
        return;
    }
    let thick = (m.font_size / 14.0).round().max(1.0);
    let under_y = y
        + (m.line * 0.5 + m.font_size * 0.5)
            .min(m.line - thick)
            .round();
    let strike_y = y + (m.line * 0.5).round();
    for (flag, at, double) in [
        (Flags::UNDERLINE, under_y, false),
        (Flags::DOUBLE_UNDERLINE, under_y, true),
        (Flags::STRIKE, strike_y, false),
    ] {
        let mut run: Option<(usize, Rgba)> = None;
        let mut flush = |run: &mut Option<(usize, Rgba)>, end: usize| {
            if let Some((start, color)) = run.take() {
                let (x, w) = (start as f32 * m.cell, (end - start) as f32 * m.cell);
                out.push(quad(x, at, w, thick, color));
                if double {
                    out.push(quad(x, at - 2.0 * thick, w, thick, color));
                }
            }
        };
        for (col, cell) in cells.iter().enumerate() {
            if cell.flags().contains(flag) {
                let (ink, _) = palette.resolve(cell);
                match run {
                    Some((_, current)) if current == ink => {}
                    _ => {
                        flush(&mut run, col);
                        run = Some((col, ink));
                    }
                }
            } else {
                flush(&mut run, col);
            }
        }
        flush(&mut run, cells.len());
    }
}

/// The cursor's quad at column `col` of visible line `k`: filled when the
/// view has the focus, an outline when not.
#[allow(clippy::too_many_arguments)]
fn cursor_quad(
    k: usize,
    col: usize,
    shape: CursorShape,
    wide: bool,
    focused: bool,
    palette: &Palette,
    m: Metrics,
    out: &mut Vec<Quad>,
) {
    let x = col as f32 * m.cell;
    let y = k as f32 * m.line;
    let w = if wide { 2.0 * m.cell } else { m.cell };
    let color = palette.cursor;
    let thick = (m.font_size / 8.0).round().max(2.0);
    match shape {
        CursorShape::Block if focused => out.push(quad(x, y, w, m.line, color)),
        CursorShape::Block => out.push(Quad {
            rect: Rect { x, y, w, h: m.line },
            color: Rgba::TRANSPARENT,
            radius: 0.0,
            border: Border { width: 1.0, color },
        }),
        CursorShape::Underline => out.push(quad(x, y + m.line - thick, w, thick, color)),
        CursorShape::Bar => out.push(quad(x, y, thick, m.line, color)),
    }
}
