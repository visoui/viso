//! The rich text editor widget: its builder, its handle and what its
//! handlers and its structure hook share.

mod draw;
mod input;
mod pieces;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_ui::virtual_list::ItemKey;
use viso_ui::{
    Axis, BoxStyle, BuildCx, Component, Controls, EventCx, FlexStyle, FontFamily, NodeId, Notice,
    NoticeKinds, Rgba, Role, Semantics, Sizing, StateId, StateValue, StateWriter, VirtualListStyle,
};

use super::edit::RichText;
use super::model::{BlockId, BlockKind, DocSelection, Document, MarkKind, Splice};
use crate::markdown::MarkdownSource;
use draw::Views;

/// How a rich text editor looks.
#[derive(Debug, Clone, PartialEq)]
pub struct RichTextStyle {
    /// The body text's size, in dp.
    pub font_size: f32,
    /// Lines this many times the font size apart.
    pub line_height: f32,
    /// The body face; `None` for the theme's.
    pub family: Option<FontFamily>,
    /// The face of code.
    pub code_family: FontFamily,
    /// Each heading level's size, as a share of the body's.
    pub heading_scale: [f32; 6],
    pub text: Rgba,
    /// Quotes, list markers and rules.
    pub muted: Rgba,
    /// Links and the caret.
    pub accent: Rgba,
    pub selection: Rgba,
    pub code_background: Rgba,
    pub background: Rgba,
    /// The room round the page.
    pub padding: f32,
    /// The room between blocks.
    pub block_gap: f32,
    /// How far each level of a list nests.
    pub indent: f32,
}

impl Default for RichTextStyle {
    fn default() -> Self {
        RichTextStyle {
            font_size: 16.0,
            line_height: 1.5,
            family: None,
            code_family: FontFamily::Monospace,
            heading_scale: [2.0, 1.6, 1.35, 1.15, 1.0, 0.9],
            text: Rgba::new(0.02, 0.02, 0.025, 1.0),
            muted: Rgba::new(0.25, 0.25, 0.28, 1.0),
            accent: Rgba::new(0.05, 0.25, 0.85, 1.0),
            selection: Rgba::new(0.35, 0.55, 1.0, 0.35),
            code_background: Rgba::new(0.0, 0.0, 0.0, 0.05),
            background: Rgba::new(1.0, 1.0, 1.0, 1.0),
            padding: 16.0,
            block_gap: 6.0,
            indent: 24.0,
        }
    }
}

impl RichTextStyle {
    /// The size block text of `kind` draws at.
    pub(crate) fn size_of(&self, kind: &BlockKind) -> f32 {
        match *kind {
            BlockKind::Heading(n) => {
                self.font_size * self.heading_scale[(n.clamp(1, 6) - 1) as usize]
            }
            BlockKind::Code { .. } => self.font_size * 0.875,
            _ => self.font_size,
        }
    }

    /// The height of a line of block text of `kind`.
    pub(crate) fn line_of(&self, kind: &BlockKind) -> f32 {
        let factor = if matches!(kind, BlockKind::Heading(_)) {
            self.line_height.min(1.3)
        } else {
            self.line_height
        };
        (self.size_of(kind) * factor).round()
    }
}

/// What the clipboard is given and read as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipboardFormat {
    /// Text alone: copying gives the selection's text, pasting takes text as
    /// it is.
    #[default]
    Plain,
    /// Markdown: copying gives the selection written as Markdown, pasting
    /// reads Markdown. Pasting as plain text takes text as it is.
    Markdown,
}

/// What the editor tells its owner after each change to the document.
type OnChange = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, &RichText)>>;

/// What the editor tells its owner of a link the primary modifier's click
/// follows.
type OnLink = Rc<RefCell<dyn FnMut(&mut EventCx<'_>, &str)>>;

/// A rich text editor over `doc`.
pub fn rich_text_editor(doc: Document) -> RichTextEditor {
    RichTextEditor {
        rt: RichText::new(doc),
        markdown: None,
        style: RichTextStyle::default(),
        size: Sizing::fill(),
        label: "Rich text editor".into(),
        format: ClipboardFormat::Plain,
        on_change: None,
        on_link: None,
        handle: None,
    }
}

/// A WYSIWYG Markdown editor over `src`: Markdown typed into it turns into
/// what it stands for, the clipboard holds Markdown, and its handle reads
/// and writes the document as Markdown, reparsing a block at a time.
pub fn markdown_editor(src: &str) -> RichTextEditor {
    let (source, blocks) = MarkdownSource::parse(src);
    let mut rt = RichText::from_blocks(blocks);
    rt.set_shortcuts(true);
    RichTextEditor {
        rt,
        markdown: Some(source),
        style: RichTextStyle::default(),
        size: Sizing::fill(),
        label: "Markdown editor".into(),
        format: ClipboardFormat::Markdown,
        on_change: None,
        on_link: None,
        handle: None,
    }
}

/// A rich text editor, to build.
pub struct RichTextEditor {
    rt: RichText,
    markdown: Option<MarkdownSource>,
    style: RichTextStyle,
    size: Sizing,
    label: String,
    format: ClipboardFormat,
    on_change: Option<OnChange>,
    on_link: Option<OnLink>,
    handle: Option<RichTextHandle>,
}

impl RichTextEditor {
    /// Look as `style` says.
    pub fn style(mut self, style: RichTextStyle) -> Self {
        self.style = style;
        self
    }

    /// Its size within its parent.
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Its accessible name.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Turn Markdown typed into it into what it stands for.
    pub fn shortcuts(mut self, on: bool) -> Self {
        self.rt.set_shortcuts(on);
        self
    }

    /// Copy and paste as `format`.
    pub fn clipboard(mut self, format: ClipboardFormat) -> Self {
        self.format = format;
        self
    }

    /// Call `f` after each change to the document.
    pub fn on_change(mut self, f: impl FnMut(&mut EventCx<'_>, &RichText) + 'static) -> Self {
        self.on_change = Some(Rc::new(RefCell::new(f)));
        self
    }

    /// Call `f` with the href of a link the primary modifier's click lands
    /// on.
    pub fn on_link(mut self, f: impl FnMut(&mut EventCx<'_>, &str) + 'static) -> Self {
        self.on_link = Some(Rc::new(RefCell::new(f)));
        self
    }

    /// Drive it through `handle`, minted with [`BuildCx::handle`] before it
    /// is built, so closures declared earlier can.
    pub fn handle(mut self, handle: RichTextHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build it into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> RichTextHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// The nodes the editor keeps.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Nodes {
    pub root: NodeId,
    /// The virtual list of the blocks: the viewport that scrolls them.
    pub list: NodeId,
}

/// A drag in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drag {
    /// Extending from the anchor by grapheme.
    Chars,
    /// Extending by word from the word first pressed.
    Words(super::model::DocPos, super::model::DocPos),
    /// Extending by block from the block first pressed.
    Blocks(usize),
}

/// Which blocks changed since the view last drew: those from `start` to the
/// last `keep` blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cover {
    pub start: usize,
    pub keep: usize,
    /// The document's length now.
    pub len: usize,
}

impl Cover {
    /// The cover over a document of `len` blocks, before any change.
    fn new(len: usize) -> Cover {
        Cover {
            start: usize::MAX,
            keep: len,
            len,
        }
    }

    /// Widens it over `splice`.
    fn add(&mut self, s: Splice) {
        self.len = self.len - s.removed + s.inserted;
        self.start = self.start.min(s.at);
        self.keep = self.keep.min(self.len - s.at - s.inserted);
    }

    fn is_empty(&self) -> bool {
        self.start == usize::MAX
    }
}

/// What a built editor's handlers, its hook and its handle share.
pub(crate) struct Parts {
    pub rt: RefCell<RichText>,
    pub style: RichTextStyle,
    pub label: String,
    pub format: ClipboardFormat,
    pub nodes: Cell<Option<Nodes>>,
    /// The cell raised to draw again.
    pub redraw: StateId,
    redraws: Cell<i32>,
    /// The views of the blocks the list mounts.
    pub views: RefCell<Views>,
    /// How many views are kept before the builder drops those of rows
    /// parked since.
    pub prune_at: Cell<usize>,
    /// The keys of the rows mounted, a buffer kept between draws.
    pub keys: RefCell<Vec<u64>>,
    /// The number each block shows, and the document version they are of.
    numbers: RefCell<(u64, Vec<u32>)>,
    /// The blocks changed since the view last drew.
    pub cover: Cell<Option<Cover>>,
    pub focused: Cell<bool>,
    /// Whether the caret shows, between blinks.
    pub blink_on: Cell<bool>,
    pub blink_token: Cell<u32>,
    pub drag: Cell<Option<Drag>>,
    /// The x, in the window, Up and Down keep.
    pub goal_x: Cell<Option<f32>>,
    /// Whether the caret at a line's wrap draws at the end of the line
    /// before.
    pub upstream: Cell<bool>,
    /// The next paste is taken as plain text.
    pub plain_paste: Cell<bool>,
    /// Whether the caret is to be scrolled into view.
    pub reveal: Cell<bool>,
    on_change: Option<OnChange>,
    pub on_link: Option<OnLink>,
    /// The document version the owner was last told of.
    told: Cell<u64>,
    /// The Markdown the document is read from and written back to.
    pub markdown: RefCell<Option<MarkdownSource>>,
    /// How many blocks the last draw that changed any gave new text to.
    pub relaid: Cell<usize>,
    /// The text nodes laid out again since the last draw.
    pub lines_due: RefCell<Vec<NodeId>>,
    /// The document's text and selection as last told to assistive
    /// technology.
    pub said: RefCell<(u64, DocSelection)>,
}

impl Parts {
    /// The number block `i` of `doc` shows: the blocks are numbered again
    /// once per document version.
    pub fn number_of(&self, doc: &Document, i: usize) -> u32 {
        let mut numbers = self.numbers.borrow_mut();
        if numbers.0 != doc.version() || numbers.1.len() != doc.len() {
            numbers.0 = doc.version();
            crate::markdown::list_numbers_into(doc.blocks(), &mut numbers.1);
        }
        numbers.1.get(i).copied().unwrap_or(0)
    }

    /// Asks for the editor to be drawn again.
    pub fn bump(&self, w: &mut (impl StateWriter + ?Sized)) {
        let n = self.redraws.get().wrapping_add(1);
        self.redraws.set(n);
        w.set(self.redraw, StateValue::Int(n));
    }

    /// Takes what the last edits changed: widens the view's cover over it,
    /// and writes the changed blocks back to the Markdown source unless
    /// `from_source`, which read them.
    pub fn settle(&self, from_source: bool) {
        let mut rt = self.rt.borrow_mut();
        let splices = rt.document_mut().take_splices();
        if splices.is_empty() {
            return;
        }
        // The length the document had before the splices.
        let before = splices
            .iter()
            .rev()
            .fold(rt.document().len(), |n, s| n - s.inserted + s.removed);
        let mut cover = self.cover.get().unwrap_or_else(|| Cover::new(before));
        let mut source = self.markdown.borrow_mut();
        let mut written = source.as_ref().map(|s| Cover::new(s.block_count()));
        for s in &splices {
            cover.add(*s);
            if let Some(w) = written.as_mut() {
                w.add(*s);
            }
        }
        self.cover.set(Some(cover));
        if let (Some(source), Some(w), false) = (source.as_mut(), written, from_source)
            && !w.is_empty()
        {
            let blocks = rt.document().blocks();
            let old = source.block_count();
            source.replace(
                blocks,
                Splice {
                    at: w.start,
                    removed: old.saturating_sub(w.start + w.keep),
                    inserted: w.len.saturating_sub(w.start + w.keep),
                },
            );
        }
    }

    /// After an edit or a move: draw it, keep the caret lit and in view,
    /// and tell the owner of a new document.
    pub fn changed(&self, ev: &mut EventCx<'_>) {
        self.settle(false);
        self.blink_on.set(true);
        self.reveal.set(true);
        input::arm_blink(self, ev);
        self.bump(ev);
        let version = self.rt.borrow().document().version();
        if version != self.told.get() {
            self.told.set(version);
            if let Some(f) = &self.on_change {
                (f.borrow_mut())(ev, &self.rt.borrow());
            }
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application keeps to read a built rich text editor's
    /// document and edit it.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the editor. Reads
    /// take any context reaching the state store, writes a state writer;
    /// once the editor is gone, reads find nothing and writes do nothing.
    /// Its writes do not call `on_change`.
    pub struct RichTextHandle;
}

impl RichTextHandle {
    fn parts(self, cx: &impl Controls) -> Option<Rc<Parts>> {
        cx.control::<Parts>(self.0)
    }

    fn parts_w(self, w: &mut dyn StateWriter) -> Option<Rc<Parts>> {
        w.controls().get::<Parts>(self.0)
    }

    /// Reads the edited document with `f`.
    pub fn with<R>(self, cx: &impl Controls, f: impl FnOnce(&RichText) -> R) -> Option<R> {
        self.parts(cx).map(|p| f(&p.rt.borrow()))
    }

    /// The document's text, its blocks a line each.
    pub fn text(self, cx: &impl Controls) -> String {
        self.with(cx, |rt| rt.document().plain_text())
            .unwrap_or_default()
    }

    /// The document as Markdown.
    pub fn markdown(self, cx: &impl Controls) -> String {
        let Some(p) = self.parts(cx) else {
            return String::new();
        };
        if let Some(source) = p.markdown.borrow().as_ref() {
            return source.text();
        }
        crate::markdown::to_markdown(p.rt.borrow().document().blocks())
    }

    /// The selection.
    pub fn selection(self, cx: &impl Controls) -> Option<DocSelection> {
        self.with(cx, RichText::selection)
    }

    /// Whether all the selection carries a mark of `kind`.
    pub fn has_mark(self, cx: &impl Controls, kind: MarkKind) -> bool {
        self.with(cx, |rt| rt.has_mark(kind)).unwrap_or(false)
    }

    /// How many blocks the editor's last draw gave new text to, shaping and
    /// laying them out again: for tests and tools.
    #[doc(hidden)]
    pub fn relaid(self, cx: &impl Controls) -> usize {
        self.parts(cx).map_or(0, |p| p.relaid.get())
    }

    /// The editor's root node: for tests and tools.
    #[doc(hidden)]
    pub fn root(self, cx: &impl Controls) -> Option<NodeId> {
        Some(self.parts(cx)?.nodes.get()?.root)
    }

    /// The text node of block `i`, while its row is mounted: for tests and
    /// tools.
    #[doc(hidden)]
    pub fn text_node(self, cx: &impl Controls, i: usize) -> Option<NodeId> {
        let p = self.parts(cx)?;
        let rt = p.rt.borrow();
        p.views
            .borrow()
            .at(rt.document().blocks(), i)
            .map(|v| v.text)
    }

    /// How many blocks hold rows: for tests and tools.
    #[doc(hidden)]
    pub fn mounted(self, cx: &impl Controls) -> usize {
        self.parts(cx).map_or(0, |p| p.views.borrow().len())
    }

    /// Edits the document with `f`, then draws what changed. Within the
    /// editor's own `on_change`, which reads the document, it does nothing.
    pub fn edit<R>(self, w: &mut dyn StateWriter, f: impl FnOnce(&mut RichText) -> R) -> Option<R> {
        let p = self.parts_w(w)?;
        let out = f(&mut *p.rt.try_borrow_mut().ok()?);
        p.settle(false);
        p.reveal.set(true);
        p.bump(w);
        Some(out)
    }

    /// Makes `sel` the selection.
    pub fn select(self, w: &mut dyn StateWriter, sel: DocSelection) {
        self.edit(w, |rt| rt.set_selection(sel));
    }

    /// Toggles `kind` over the selection.
    pub fn toggle_mark(self, w: &mut dyn StateWriter, kind: MarkKind) {
        self.edit(w, |rt| rt.toggle_mark(kind));
    }

    /// Makes the blocks the selection touches a `kind`.
    pub fn set_block_kind(self, w: &mut dyn StateWriter, kind: BlockKind) {
        self.edit(w, |rt| rt.set_block_kind(kind));
    }

    /// Links the selection to `href`, or unlinks it.
    pub fn set_link(self, w: &mut dyn StateWriter, href: Option<&str>) {
        self.edit(w, |rt| rt.set_link(href));
    }

    /// Inserts `text` in place of the selection.
    pub fn insert_text(self, w: &mut dyn StateWriter, text: &str) {
        self.edit(w, |rt| rt.insert_text(text));
    }

    pub fn undo(self, w: &mut dyn StateWriter) -> bool {
        self.edit(w, RichText::undo).unwrap_or(false)
    }

    pub fn redo(self, w: &mut dyn StateWriter) -> bool {
        self.edit(w, RichText::redo).unwrap_or(false)
    }

    /// Shows `doc` in place of the document, as one undo step.
    pub fn set_document(self, w: &mut dyn StateWriter, doc: Document) {
        let mut blocks = doc.blocks().to_vec();
        for b in &mut blocks {
            b.id = BlockId::NEW;
        }
        self.edit(w, |rt| {
            let n = rt.document().len();
            rt.change(super::edit::StepKind::Other, 0..n, |b, _| {
                *b = blocks;
                DocSelection::default()
            });
        });
    }

    /// Shows the document `src` reads as. The editor keeps the Markdown it
    /// was last given or wrote: only the blocks the difference touches are
    /// read again and drawn again, as one undo step.
    pub fn set_markdown(self, w: &mut dyn StateWriter, src: &str) {
        let Some(p) = self.parts_w(w) else {
            return;
        };
        {
            let mut source = p.markdown.borrow_mut();
            let source = source.get_or_insert_with(|| {
                MarkdownSource::from_blocks(p.rt.borrow().document().blocks())
            });
            let old = source.text();
            let Some((range, text)) = difference(&old, src) else {
                return;
            };
            let Ok(mut rt) = p.rt.try_borrow_mut() else {
                return;
            };
            let reparse = source.edit(range, text);
            let sel = rt.selection();
            let mut blocks = reparse.blocks;
            rt.change(
                super::edit::StepKind::Other,
                reparse.at..reparse.at + reparse.removed,
                |b, _| {
                    // The blocks read again keep the ids of those they
                    // replace, so their rows are kept.
                    for (new, old) in blocks.iter_mut().zip(b.iter()) {
                        new.id = old.id;
                    }
                    *b = blocks;
                    sel
                },
            );
        }
        p.settle(true);
        p.bump(w);
    }

    /// How many blocks the last [`set_markdown`](Self::set_markdown) read
    /// again.
    pub fn reparsed(self, cx: &impl Controls) -> usize {
        self.parts(cx)
            .and_then(|p| p.markdown.borrow().as_ref().map(MarkdownSource::reparsed))
            .unwrap_or(0)
    }
}

/// The byte range of `old` that `new` replaces, held to character
/// boundaries, and what replaces it; `None` when they are the same.
fn difference<'a>(old: &str, new: &'a str) -> Option<(std::ops::Range<usize>, &'a str)> {
    if old == new {
        return None;
    }
    let mut start = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(start) || !new.is_char_boundary(start) {
        start -= 1;
    }
    let max_tail = old.len().min(new.len()) - start;
    let mut tail = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_tail)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - tail) || !new.is_char_boundary(new.len() - tail) {
        tail -= 1;
    }
    Some((start..old.len() - tail, &new[start..new.len() - tail]))
}

impl Component for RichTextEditor {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let style = self.style.clone();
        let redraw = cx.state(StateValue::Int(0));
        let parts = Rc::new(Parts {
            rt: RefCell::new(self.rt.clone()),
            style: style.clone(),
            label: self.label.clone(),
            format: self.format,
            nodes: Cell::new(None),
            redraw,
            redraws: Cell::new(0),
            views: RefCell::new(Views::default()),
            prune_at: Cell::new(draw::PRUNE_AT),
            keys: RefCell::new(Vec::new()),
            numbers: RefCell::new((u64::MAX, Vec::new())),
            cover: Cell::new(None),
            focused: Cell::new(false),
            blink_on: Cell::new(true),
            blink_token: Cell::new(0),
            drag: Cell::new(None),
            goal_x: Cell::new(None),
            upstream: Cell::new(false),
            plain_paste: Cell::new(false),
            reveal: Cell::new(false),
            on_change: self.on_change.clone(),
            on_link: self.on_link.clone(),
            told: Cell::new(self.rt.document().version()),
            markdown: RefCell::new(self.markdown.clone()),
            relaid: Cell::new(0),
            lines_due: RefCell::new(Vec::new()),
            said: RefCell::new((u64::MAX, DocSelection::default())),
        });
        let len = self.rt.document().len();
        let keys = Rc::downgrade(&parts);
        let rows = Rc::downgrade(&parts);
        let mut list = None;
        let root = cx.flex(
            FlexStyle {
                axis: Axis::Column,
                size: self.size,
                style: BoxStyle::solid(style.background),
                ..FlexStyle::default()
            },
            |cx| {
                list = Some(cx.virtual_list_keyed(
                    VirtualListStyle {
                        axis: Axis::Column,
                        size: Sizing::fill(),
                        estimated_row: style.line_of(&BlockKind::Paragraph) + style.block_gap,
                        ..VirtualListStyle::default()
                    },
                    len,
                    move |i| {
                        keys.upgrade()
                            .and_then(|p| {
                                let rt = p.rt.try_borrow().ok()?;
                                Some(draw::key_of(rt.document().blocks(), i))
                            })
                            .unwrap_or(ItemKey(u64::MAX - i as u64))
                    },
                    move |i, cx| {
                        if let Some(parts) = rows.upgrade() {
                            draw::mount(&parts, i, cx);
                        }
                    },
                ));
            },
        );
        let Some(list) = list else {
            return;
        };
        let nodes = Nodes {
            root: root.id(),
            list: list.id(),
        };
        parts.nodes.set(Some(nodes));
        cx.focusable(root, true);
        cx.count_clicks(root);
        cx.cursor(root, viso_ui::CursorIcon::Text);
        cx.semantics(
            root,
            Semantics::role(Role::TextField).with_label(self.label.clone()),
        );
        let keys = Rc::clone(&parts);
        cx.on_key(root, move |ev| input::on_key(&keys, ev));
        let pointer = Rc::clone(&parts);
        cx.on_pointer(root, move |ev| input::on_pointer(&pointer, ev));
        // New lines for a block's text: the caret and the selection are
        // drawn again over them.
        let told = Rc::downgrade(&parts);
        cx.watch(
            root,
            NoticeKinds::TEXT_LINES,
            Box::new(move |notice, states| {
                if let (Notice::TextLines { node }, Some(parts)) = (notice, told.upgrade()) {
                    parts.lines_due.borrow_mut().push(*node);
                    parts.bump(states);
                }
            }),
        );
        let hook = Rc::downgrade(&parts);
        cx.structure(|s| {
            draw::update(&parts, s);
            s.store
                .add_structure_hook(root.id(), [redraw], move |s, _| {
                    if let Some(parts) = hook.upgrade() {
                        draw::update(&parts, s);
                    }
                });
        });
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, root.id(), Rc::clone(&parts));
        }
    }
}
