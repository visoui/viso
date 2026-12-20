//! The PDF viewer: a [`read`](crate::read) document's pages in a column
//! that scrolls, zooms and selects text.
//!
//! Its pages are a virtual list's rows, so only the pages about the ones
//! shown are read and built, whatever the document's length. A page is read
//! on the worker pool, its sheet blank until then; a page read is kept while
//! it stays near, and read again when it comes back. Each page is
//! drawn as vectors in its own points — its text as its fonts' outlines —
//! and mapped onto its box at any zoom, so a zoom moves no vertex until the
//! renderer draws it at the new size, sharp. Images are the app's assets,
//! placed over the page where it draws them.
//!
//! The pointer selects: a drag selects the characters it passes, across
//! pages, a double click a word, a triple click a line, and Shift extends.
//! The primary modifier with A selects everything, with C copies, with `=`,
//! `-` and `0` zooms in, out and to fit; Escape clears. A pinch, or the wheel
//! with Control held, zooms about the point under it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use viso::render::asset::{RasterImage, texture};
use viso::render::{Border, Path, PathPaint, Primitive, Quad};
use viso::ui::adaptive::{AnchorId, EnvField, LayoutDirection};
use viso::ui::{
    AbsoluteInsets, AbsoluteStyle, Align, Asset, AssetFit, Axis, BoxStyle, BuildCx, Component,
    ControlId, Controls, CursorIcon, DirtyClass, DispatchPhase, Drawing, EventCx, FlexStyle, Inset,
    Justify, Key, LeafStyle, Length, NodeId, Placement, PointerButtons, PointerPhase, Role,
    ScrollBars, ScrollRequest, Semantics, Shadow, Sizing, Span, StateId, StateValue, StructureCx,
    Vec2, VirtualListStyle, primary_is_logo,
};

use crate::read::{Document, Mark, Page, PageImage, Pixels, TextLayer};
use crate::{Rect, Rgba};

/// Device-independent pixels a point takes at the actual size: 96 an inch.
const ACTUAL: f32 = 96.0 / 72.0;

/// How many pages read a viewer keeps.
const KEPT: usize = 12;

/// How much a zoom key zooms by.
const STEP: f32 = 1.25;

/// How large a [`PdfView`] shows its pages.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PdfZoom {
    /// The widest page as wide as the viewer, its margins aside, however the
    /// viewer is resized.
    FitWidth,
    /// `scale` times the actual size: at 1 a page is as large on the screen
    /// as on paper, 96 device-independent pixels an inch.
    Scale(f32),
}

/// How a [`PdfView`] looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfViewStyle {
    /// Its size within its parent.
    pub size: Sizing,
    /// What shows around the pages.
    pub background: Rgba,
    /// The pages' paper, under what they draw.
    pub paper: Rgba,
    /// The shadow each page casts, if any.
    pub shadow: Option<Shadow>,
    /// The room between two pages and around them.
    pub gap: f32,
    /// What marks the text selected, over it.
    pub selection: Rgba,
    /// The least and the most scale a zoom reaches, of the actual size.
    pub min_scale: f32,
    pub max_scale: f32,
}

impl Default for PdfViewStyle {
    fn default() -> Self {
        PdfViewStyle {
            size: Sizing::fill(),
            background: Rgba::new(0.13, 0.13, 0.14, 1.0),
            paper: Rgba::new(1.0, 1.0, 1.0, 1.0),
            shadow: Some(Shadow::below(Rgba::new(0.0, 0.0, 0.0, 0.3), 1.0, 6.0)),
            gap: 16.0,
            selection: Rgba::new(0.0, 0.25, 1.0, 0.3),
            min_scale: 0.1,
            max_scale: 8.0,
        }
    }
}

/// A place in a document's text: before glyph `index` of page `page`'s
/// [`TextLayer`], its glyph count after the last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PdfCaret {
    pub page: usize,
    pub index: usize,
}

/// The text selected: from `start` to `end`, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfSelection {
    pub start: PdfCaret,
    pub end: PdfCaret,
}

type OnSelection = Box<dyn FnMut(&mut EventCx<'_>, Option<PdfSelection>)>;

/// A viewer of `doc`'s pages, fit to its width until told otherwise.
///
/// ```no_run
/// use std::sync::Arc;
/// use viso::ui::{BuildCx, Component};
/// use viso_pdf::read::Document;
///
/// fn view(cx: &mut BuildCx<'_>, doc: Arc<Document>) {
///     viso_pdf::pdf_view(doc)
///         .on_selection(|_ev, selection| println!("{selection:?}"))
///         .build(cx);
/// }
/// ```
pub fn pdf_view(doc: Arc<Document>) -> PdfView {
    PdfView {
        doc,
        style: PdfViewStyle::default(),
        zoom: PdfZoom::FitWidth,
        label: None,
        on_selection: RefCell::new(None),
        handle: None,
    }
}

/// A viewer of a document's pages (see [`pdf_view`]).
pub struct PdfView {
    doc: Arc<Document>,
    style: PdfViewStyle,
    zoom: PdfZoom,
    label: Option<String>,
    on_selection: RefCell<Option<OnSelection>>,
    handle: Option<PdfHandle>,
}

impl PdfView {
    /// Look as `style` says.
    pub fn style(mut self, style: PdfViewStyle) -> Self {
        self.style = style;
        self
    }

    /// Open at `zoom`.
    pub fn zoom(mut self, zoom: PdfZoom) -> Self {
        self.zoom = zoom;
        self
    }

    /// Give it an accessible name; the document's title otherwise.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Hear the selection as it changes, `None` once nothing is selected.
    pub fn on_selection(
        self,
        handler: impl FnMut(&mut EventCx<'_>, Option<PdfSelection>) + 'static,
    ) -> Self {
        *self.on_selection.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Drive it through `handle`, minted with
    /// [`BuildCx::handle`](viso::ui::BuildCx::handle).
    pub fn handle(mut self, handle: PdfHandle) -> Self {
        self.handle = Some(handle);
        self
    }
}

viso::ui::control_handle! {
    /// A built [`PdfView`], to zoom it, turn it to a page and read what it
    /// has selected. `Copy`; once the viewer is gone every call is a no-op.
    pub struct PdfHandle;
}

impl PdfHandle {
    /// The scale it shows its pages at, of the actual size.
    pub fn scale(self, cx: &impl Controls) -> Option<f32> {
        Some(cx.control::<Parts>(self.0)?.0.zoom.get() / ACTUAL)
    }

    /// Show the pages at `zoom`, keeping the middle of what it shows in
    /// place.
    pub fn set_zoom(self, ev: &mut EventCx<'_>, zoom: PdfZoom) {
        if let Some(parts) = ev.control::<Parts>(self.0) {
            parts.0.zoom_to(ev, zoom, None);
        }
    }

    /// Scroll page `page` into view, its top at the top.
    pub fn show_page(self, ev: &mut EventCx<'_>, page: usize) {
        if let Some(parts) = ev.control::<Parts>(self.0) {
            parts.0.reveal.set(Some(page));
            parts.0.ask(ev, Pending::REVEAL);
        }
    }

    /// The text selected, if any is.
    pub fn selection(self, cx: &impl Controls) -> Option<PdfSelection> {
        cx.control::<Parts>(self.0)?.0.selection()
    }

    /// The text selected, as it reads: pages apart by a line break.
    pub fn selected_text(self, cx: &impl Controls) -> String {
        match cx.control::<Parts>(self.0) {
            Some(parts) => parts.0.selected_text(),
            None => String::new(),
        }
    }

    /// Select the whole document's text.
    pub fn select_all(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<Parts>(self.0) {
            parts.0.select_all(ev);
        }
    }

    /// Select nothing.
    pub fn clear_selection(self, ev: &mut EventCx<'_>) {
        if let Some(parts) = ev.control::<Parts>(self.0) {
            parts.0.select(ev, None);
        }
    }
}

/// What a viewer's handlers and its handle share.
struct Parts(Rc<Viewer>);

/// What the next structure pass applies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Pending(u8);

impl Pending {
    /// The zoom changed.
    const ZOOM: Pending = Pending(1);
    /// The selection changed.
    const LOOKS: Pending = Pending(1 << 1);
    /// A page asks to be shown.
    const REVEAL: Pending = Pending(1 << 2);

    fn has(self, other: Pending) -> bool {
        self.0 & other.0 != 0
    }
}

/// A page read and made into what its row shows.
struct Shown {
    layers: Vec<Layer>,
    text: Arc<TextLayer>,
}

/// One layer of a page, in paint order.
struct Layer {
    what: Content,
    /// The box of the page it shows within, in points; all of it if none.
    clip: Option<Rect>,
}

enum Content {
    /// Vectors between two images, or two clips.
    Vector(Drawing),
    /// An image, over the box `at` of the page (in points) and as opaque as
    /// `tint` says.
    Image {
        asset: Asset,
        at: Rect,
        tint: Option<Rgba>,
    },
}

/// What a built viewer's structure pass works on.
#[derive(Clone, Copy)]
struct Built {
    viewport: NodeId,
    canvas: NodeId,
    revision: StateId,
    anchor: AnchorId,
}

/// The nodes of a page's row.
#[derive(Clone, Copy)]
struct RowNodes {
    row: NodeId,
    page: NodeId,
    /// What holds the page's layers, under its highlight.
    content: NodeId,
    highlight: NodeId,
}

/// How a press selects as the pointer moves on.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Unit {
    Char,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Gesture {
    None,
    /// A press selecting by `unit`, from what it first selected.
    Select {
        unit: Unit,
        origin: (PdfCaret, PdfCaret),
    },
}

struct Viewer {
    doc: Arc<Document>,
    style: PdfViewStyle,
    /// Each page's size in points.
    sizes: Vec<[f32; 2]>,
    widest: f32,
    /// Device-independent pixels a point takes.
    zoom: Cell<f32>,
    /// Whether the zoom follows the viewport's width.
    fit: Cell<bool>,
    /// The viewport's width as last laid out.
    width: Cell<f32>,
    /// Where each row starts down the canvas at the zoom, the canvas's
    /// length last.
    tops: RefCell<Vec<f32>>,
    /// The pages read, the most recently shown last.
    shown: RefCell<Vec<(usize, Rc<Shown>)>>,
    /// The pages being read on the worker pool.
    reading: RefCell<Vec<usize>>,
    /// The pages read since the last structure pass, to show in their rows.
    arrived: RefCell<Vec<usize>>,
    rows: RefCell<HashMap<usize, RowNodes>>,
    /// The selection's ends, in order.
    range: Cell<Option<(PdfCaret, PdfCaret)>>,
    gesture: Cell<Gesture>,
    /// A zoom asked: the zoom and the point of the viewport it keeps still.
    target: Cell<Option<(f32, Option<Vec2>)>>,
    reveal: Cell<Option<usize>>,
    built: Cell<Option<Built>>,
    pending: Cell<Pending>,
    on_selection: RefCell<Option<OnSelection>>,
}

impl Viewer {
    fn count(&self) -> usize {
        self.sizes.len()
    }

    /// Row `i`'s length at zoom `z`.
    fn extent(&self, i: usize, z: f32) -> f32 {
        let gap = self.style.gap;
        let last = if i + 1 == self.count() { gap } else { 0.0 };
        self.sizes[i][1] * z + gap + last
    }

    fn place_rows(&self) {
        let z = self.zoom.get();
        let mut tops = Vec::with_capacity(self.count() + 1);
        let mut y = 0.0;
        for i in 0..self.count() {
            tops.push(y);
            y += self.extent(i, z);
        }
        tops.push(y);
        *self.tops.borrow_mut() = tops;
    }

    /// How wide the rows are at zoom `z`.
    fn across(&self, z: f32) -> f32 {
        self.widest * z + 2.0 * self.style.gap
    }

    /// The zoom that fits the widest page to a viewport `width` wide.
    fn fitting(&self, width: f32) -> f32 {
        let room = (width - 2.0 * self.style.gap).max(1.0);
        self.clamp(room / self.widest.max(1.0))
    }

    fn clamp(&self, z: f32) -> f32 {
        z.clamp(self.style.min_scale * ACTUAL, self.style.max_scale * ACTUAL)
    }

    /// The page at canvas-local `q` and the point of it there, by the rows
    /// at the zoom, the rows `row_w` wide.
    fn locate(&self, q: Vec2, row_w: f32) -> (usize, [f32; 2]) {
        let tops = self.tops.borrow();
        let n = self.count();
        let i = tops[..n]
            .partition_point(|&t| t <= q.y)
            .saturating_sub(1)
            .min(n - 1);
        let z = self.zoom.get();
        let [w, _] = self.sizes[i];
        let x0 = (row_w - w * z) / 2.0;
        let y0 = tops[i] + self.style.gap;
        (i, [(q.x - x0) / z, (q.y - y0) / z])
    }

    /// Where page `i`'s point `pt` is on the canvas.
    fn position(&self, i: usize, pt: [f32; 2], row_w: f32) -> Vec2 {
        let z = self.zoom.get();
        let x0 = (row_w - self.sizes[i][0] * z) / 2.0;
        let y0 = self.tops.borrow()[i] + self.style.gap;
        Vec2 {
            x: x0 + pt[0] * z,
            y: y0 + pt[1] * z,
        }
    }

    /// Page `i` read, if it is kept: kept the longer for being asked.
    fn kept(&self, i: usize) -> Option<Rc<Shown>> {
        let mut kept = self.shown.borrow_mut();
        let at = kept.iter().position(|(p, _)| *p == i)?;
        let entry = kept.remove(at);
        let shown = Rc::clone(&entry.1);
        kept.push(entry);
        Some(shown)
    }

    /// Keeps page `i` read, while it is among the last pages shown.
    fn keep(&self, i: usize, shown: Rc<Shown>) {
        let mut kept = self.shown.borrow_mut();
        kept.retain(|(p, _)| *p != i);
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((i, shown));
    }

    /// Page `i`'s text, read for it alone when it is not kept.
    fn text(&self, i: usize) -> Arc<TextLayer> {
        if let Some((_, shown)) = self.shown.borrow().iter().find(|(p, _)| *p == i) {
            return Arc::clone(&shown.text);
        }
        Arc::new(self.doc.page(i).map(|p| p.text).unwrap_or_default())
    }

    fn selection(&self) -> Option<PdfSelection> {
        self.range
            .get()
            .filter(|(a, b)| a != b)
            .map(|(start, end)| PdfSelection { start, end })
    }

    fn selected_text(&self) -> String {
        let Some(sel) = self.selection() else {
            return String::new();
        };
        let mut out = String::new();
        for page in sel.start.page..=sel.end.page {
            let text = self.text(page);
            let from = if page == sel.start.page {
                sel.start.index
            } else {
                0
            };
            let to = if page == sel.end.page {
                sel.end.index
            } else {
                text.chars.len()
            };
            if page != sel.start.page {
                out.push('\n');
            }
            out.push_str(text.slice(from, to));
        }
        out
    }

    /// Ask the next structure pass to apply `pending`.
    fn ask(&self, ev: &mut EventCx<'_>, pending: Pending) {
        let Some(built) = self.built.get() else {
            return;
        };
        self.pending.set(Pending(self.pending.get().0 | pending.0));
        let n = match ev.get(built.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(built.revision, StateValue::Int(n.wrapping_add(1)));
    }

    /// Select `range`, or nothing, and tell the handler.
    fn select(&self, ev: &mut EventCx<'_>, range: Option<(PdfCaret, PdfCaret)>) {
        if self.range.get() == range {
            return;
        }
        let was = self.selection();
        self.range.set(range);
        self.ask(ev, Pending::LOOKS);
        let selection = self.selection();
        if selection == was {
            return;
        }
        let handler = self.on_selection.borrow_mut().take();
        if let Some(mut handler) = handler {
            handler(ev, selection);
            let mut slot = self.on_selection.borrow_mut();
            if slot.is_none() {
                *slot = Some(handler);
            }
        }
    }

    fn select_all(&self, ev: &mut EventCx<'_>) {
        let last = self.count() - 1;
        let end = PdfCaret {
            page: last,
            index: self.text(last).chars.len(),
        };
        self.select(ev, Some((PdfCaret { page: 0, index: 0 }, end)));
    }

    /// Zoom to `zoom`, keeping the viewport's point `at` (its middle by
    /// default) still.
    fn zoom_to(&self, ev: &mut EventCx<'_>, zoom: PdfZoom, at: Option<Vec2>) {
        match zoom {
            PdfZoom::FitWidth => {
                self.fit.set(true);
                self.target.set(Some((self.fitting(self.width.get()), at)));
            }
            PdfZoom::Scale(scale) => {
                self.fit.set(false);
                self.target.set(Some((self.clamp(scale * ACTUAL), at)));
            }
        }
        self.ask(ev, Pending::ZOOM);
    }

    /// The caret nearest the window point `p`, by the canvas's box.
    fn caret_at(&self, ev: &EventCx<'_>, p: Vec2) -> Option<(PdfCaret, Vec2)> {
        let built = self.built.get()?;
        let canvas = ev.rect_of(built.canvas)?;
        let q = Vec2 {
            x: p.x - canvas.x,
            y: p.y - canvas.y,
        };
        let (page, pt) = self.locate(q, canvas.w);
        let text = self.text(page);
        let index = text
            .caret_at(viso::render::Point::new(pt[0], pt[1]))
            .unwrap_or(0);
        Some((PdfCaret { page, index }, Vec2 { x: pt[0], y: pt[1] }))
    }

    /// The carets around `unit` at `caret`, the point `pt` of its page
    /// under the pointer.
    fn unit_at(&self, unit: Unit, caret: PdfCaret, pt: Vec2) -> (PdfCaret, PdfCaret) {
        if unit == Unit::Char {
            return (caret, caret);
        }
        let text = self.text(caret.page);
        if text.chars.is_empty() {
            return (caret, caret);
        }
        // The glyph under the pointer: the one before the caret when the
        // pointer is on it.
        let mut i = caret.index.min(text.chars.len() - 1);
        if caret.index > 0 {
            let before = text.chars[caret.index - 1].bounds;
            if pt.x <= before.x + before.w {
                i = caret.index - 1;
            }
        }
        let range = match unit {
            Unit::Word => text.word(i),
            _ => text.line(i),
        };
        let at = |index| PdfCaret {
            page: caret.page,
            index,
        };
        (at(range.start), at(range.end))
    }
}

/// Page `page` made into layers: its vectors drawn in its points, broken
/// where an image comes between.
fn make_shown(page: Page) -> Shown {
    let [w, h] = page.size;
    let extent = Vec2 { x: w, y: h };
    let mut layers = Vec::new();
    let mut prims: Vec<Primitive> = Vec::new();
    // The clip the vectors gathered show within.
    let mut within: Option<Rect> = None;
    let flush = |prims: &mut Vec<Primitive>, layers: &mut Vec<Layer>, clip: Option<Rect>| {
        if !prims.is_empty() {
            let drawing = Drawing::new(std::mem::take(prims), extent).scaling_strokes();
            layers.push(Layer {
                what: Content::Vector(drawing),
                clip,
            });
        }
    };
    for mark in page.marks {
        let (path, fill, stroke, text, clip) = match mark {
            Mark::Fill {
                path,
                color,
                text,
                clip,
            } => (path, Some(color), None, text, clip),
            Mark::Stroke { path, stroke, clip } => (path, None, Some(stroke), false, clip),
            Mark::Image {
                image,
                transform,
                alpha,
                clip,
            } => {
                let Some((asset, at)) = image_asset(&image, &transform) else {
                    continue;
                };
                flush(&mut prims, &mut layers, within);
                let tint = (alpha < 1.0).then(|| Rgba::new(1.0, 1.0, 1.0, alpha));
                layers.push(Layer {
                    what: Content::Image { asset, at, tint },
                    clip,
                });
                continue;
            }
        };
        if clip != within {
            flush(&mut prims, &mut layers, within);
            within = clip;
        }
        prims.push(Primitive::Path(Box::new(Path {
            cmds: path,
            fill,
            stroke,
            shadow: None,
            paint: PathPaint {
                text,
                ..PathPaint::default()
            },
        })));
    }
    flush(&mut prims, &mut layers, within);
    Shown {
        layers,
        text: Arc::new(page.text),
    }
}

/// An image as an asset and the box of the page it covers: turned and
/// flipped upright where its transform turns it a quarter at a time.
fn image_asset(image: &PageImage, m: &[f32; 6]) -> Option<(Asset, Rect)> {
    let at = |u: f32, v: f32| (m[0] * u + m[2] * v + m[4], m[1] * u + m[3] * v + m[5]);
    let corners = [at(0.0, 1.0), at(1.0, 1.0), at(0.0, 0.0), at(1.0, 0.0)];
    let (x0, x1) = corners
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), c| {
            (a.min(c.0), b.max(c.0))
        });
    let (y0, y1) = corners
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), c| {
            (a.min(c.1), b.max(c.1))
        });
    let rect = Rect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    };
    if !(rect.w > 0.0 && rect.h > 0.0) || !rect.w.is_finite() || !rect.h.is_finite() {
        return None;
    }
    let asset = match &image.pixels {
        Pixels::Jpeg(bytes) => Asset::bytes(Arc::clone(bytes)),
        Pixels::Rgba(rgba) => {
            // The image's x axis runs along (a, b) on the page, its rows
            // down along (-c, -d).
            let (ax, ay, dx, dy) = (m[0], m[1], -m[2], -m[3]);
            let aligned = |p: f32, q: f32| q.abs() <= p.abs() * 1e-3;
            let orient = if aligned(ax, ay) && aligned(dy, dx) {
                Some(Orient {
                    swap: false,
                    flip_x: ax < 0.0,
                    flip_y: dy < 0.0,
                })
            } else if aligned(ay, ax) && aligned(dx, dy) {
                Some(Orient {
                    swap: true,
                    flip_x: dx < 0.0,
                    flip_y: ay < 0.0,
                })
            } else {
                None
            };
            let (w, h, pixels) = match orient {
                Some(o) if o != Orient::UPRIGHT => {
                    orient_pixels(image.width, image.height, rgba, o)
                }
                _ => (image.width, image.height, rgba.to_vec()),
            };
            Asset::bytes(raster(w, h, &pixels)?)
        }
    };
    Some((asset, rect))
}

/// How an image's pixels are laid on the page: across and down swapped,
/// then each mirrored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Orient {
    swap: bool,
    flip_x: bool,
    flip_y: bool,
}

impl Orient {
    const UPRIGHT: Orient = Orient {
        swap: false,
        flip_x: false,
        flip_y: false,
    };
}

/// `rgba`'s pixels, `w` by `h`, as the page shows them upright.
fn orient_pixels(w: u32, h: u32, rgba: &[u8], o: Orient) -> (u32, u32, Vec<u8>) {
    let (w, h) = (w as usize, h as usize);
    let (ow, oh) = if o.swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; ow * oh * 4];
    for v in 0..h {
        for u in 0..w {
            let (x, y) = if o.swap { (v, u) } else { (u, v) };
            let x = if o.flip_x { ow - 1 - x } else { x };
            let y = if o.flip_y { oh - 1 - y } else { y };
            let from = (v * w + u) * 4;
            let to = (y * ow + x) * 4;
            out[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    (ow as u32, oh as u32, out)
}

/// `rgba`'s straight sRGB pixels, `w` by `h`, as a converted image: the
/// premultiplied texels behind a header, shown with no decode, the decoded
/// image borrowing the asset's bytes.
fn raster(w: u32, h: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let image = RasterImage::from_straight_rgba8(w, h, rgba).ok()?;
    Some(texture::write(&image))
}

/// A child over the box `r` of an absolute parent over the box `of`.
fn within(of: Rect, r: Rect) -> (Placement, Sizing) {
    (
        Placement::Absolute(AbsoluteInsets {
            top: Some(Span::pct((r.y - of.y) / of.h * 100.0)),
            start: Some(Span::pct((r.x - of.x) / of.w * 100.0)),
            end: None,
            bottom: None,
        }),
        Sizing {
            width: Length::pct(r.w / of.w * 100.0),
            height: Length::pct(r.h / of.h * 100.0),
        },
    )
}

/// Build `leaf` over the box `r` of a page `w` by `h` points, within the
/// box `clip` of it when one is given.
fn put(
    cx: &mut BuildCx<'_>,
    [w, h]: [f32; 2],
    clip: Option<Rect>,
    r: Rect,
    leaf: impl FnOnce(&mut BuildCx<'_>, Sizing),
) {
    let page = Rect {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    let Some(clip) = clip.filter(|c| c.w > 0.0 && c.h > 0.0) else {
        let (place, size) = within(page, r);
        cx.place(place);
        leaf(cx, size);
        return;
    };
    let (place, size) = within(page, clip);
    cx.place(place);
    let shown = cx.absolute(
        AbsoluteStyle {
            padding: Inset::default(),
            size,
            style: BoxStyle::NONE,
        },
        |cx| {
            let (place, size) = within(clip, r);
            cx.place(place);
            leaf(cx, size);
        },
    );
    cx.clip(shown, true);
}

/// A child placed over all of its absolute parent.
fn whole() -> (Placement, Sizing) {
    (
        Placement::Absolute(AbsoluteInsets {
            top: Some(Span::ZERO),
            start: Some(Span::ZERO),
            end: None,
            bottom: None,
        }),
        Sizing {
            width: Length::pct(100.0),
            height: Length::pct(100.0),
        },
    )
}

/// Page `i`'s selection marks, in its points.
fn highlight(viewer: &Viewer, i: usize) -> Drawing {
    let [w, h] = viewer.sizes[i];
    let mut prims = Vec::new();
    if let Some((a, b)) = viewer.range.get()
        && a != b
        && (a.page..=b.page).contains(&i)
    {
        let text = viewer.text(i);
        let from = if i == a.page { a.index } else { 0 };
        let to = if i == b.page {
            b.index
        } else {
            text.chars.len()
        };
        for rect in text.rects(from, to) {
            prims.push(Primitive::Quad(Quad {
                rect,
                color: viewer.style.selection,
                radius: 0.0,
                border: Border::NONE,
            }));
        }
    }
    Drawing::new(prims, Vec2 { x: w, y: h })
}

/// Page `i` made into layers on the worker pool, once however often it is
/// asked; shown in its row in the structure pass after it is read.
fn read(viewer: &Rc<Viewer>, s: &mut StructureCx<'_>, i: usize) {
    let Some(built) = viewer.built.get() else {
        return;
    };
    if viewer.reading.borrow().contains(&i) {
        return;
    }
    let doc = Arc::clone(&viewer.doc);
    let weak = Rc::downgrade(viewer);
    let revision = built.revision;
    let task: viso::ui::TaskFuture = Box::pin(async move {
        let shown = viso::ui::work::run(move || doc.page(i).map(make_shown)).await;
        let then: viso::ui::Continuation =
            Box::new(move |cx: &mut viso::ui::context::UpdateCx<'_>| {
                let Some(viewer) = weak.upgrade() else {
                    return;
                };
                viewer.reading.borrow_mut().retain(|&p| p != i);
                let shown = shown.unwrap_or_else(|| Shown {
                    layers: Vec::new(),
                    text: Arc::default(),
                });
                viewer.keep(i, Rc::new(shown));
                viewer.arrived.borrow_mut().push(i);
                let n = match cx.get(revision) {
                    Some(StateValue::Int(n)) => n,
                    _ => 0,
                };
                cx.set(revision, StateValue::Int(n.wrapping_add(1)));
            });
        Some(then)
    });
    if s.store.spawn_task(built.viewport, task).is_some() {
        viewer.reading.borrow_mut().push(i);
    }
}

/// Page `i`'s layers, built under `cx`'s parent: the sheet's box.
fn layers(cx: &mut BuildCx<'_>, [w, h]: [f32; 2], shown: &Shown) {
    let all = Rect {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    for layer in &shown.layers {
        match &layer.what {
            Content::Vector(drawing) => {
                put(cx, [w, h], layer.clip, all, |cx, size| {
                    cx.drawing(size, drawing.clone());
                });
            }
            Content::Image { asset, at, tint } => {
                put(cx, [w, h], layer.clip, *at, |cx, size| {
                    let leaf = cx.leaf(LeafStyle {
                        size,
                        style: BoxStyle::NONE,
                    });
                    cx.asset(leaf, asset, AssetFit::Fill, *tint);
                });
            }
        }
    }
}

/// What a reader hears of page `i`: its place and, read, its text.
fn page_semantics(viewer: &Viewer, i: usize, shown: Option<&Shown>) -> Semantics {
    let label = format!("Page {} of {}", i + 1, viewer.count());
    let semantics = Semantics::role(Role::Group).with_label(label);
    match shown {
        Some(shown) => semantics.with_value(shown.text.text.clone()),
        None => semantics,
    }
}

fn build_row(viewer: &Rc<Viewer>, i: usize, cx: &mut BuildCx<'_>) {
    let style = viewer.style;
    let z = viewer.zoom.get();
    let [w, h] = viewer.sizes[i];
    let shown = viewer.kept(i);
    if shown.is_none() {
        cx.structure(|s| read(viewer, s, i));
    }
    let (mut page, mut content, mut marks) = (None, None, None);
    let row = cx.flex(
        FlexStyle {
            axis: Axis::Column,
            align: Align::Center,
            justify: Justify::Start,
            padding: Inset {
                top: style.gap,
                ..Inset::default()
            },
            size: Sizing {
                width: Length::fill(),
                height: Length::Fixed(viewer.extent(i, z)),
            },
            ..FlexStyle::default()
        },
        |cx| {
            let sheet = cx.absolute(
                AbsoluteStyle {
                    padding: Inset::default(),
                    size: Sizing::fixed(w * z, h * z),
                    style: BoxStyle::solid(style.paper),
                },
                |cx| {
                    let (place, size) = whole();
                    cx.place(place);
                    let held = cx.absolute(
                        AbsoluteStyle {
                            padding: Inset::default(),
                            size,
                            style: BoxStyle::NONE,
                        },
                        |cx| {
                            if let Some(shown) = &shown {
                                layers(cx, [w, h], shown);
                            }
                        },
                    );
                    content = Some(held.id());
                    let (place, size) = whole();
                    cx.place(place);
                    marks = Some(cx.drawing(size, highlight(viewer, i)).id());
                },
            );
            if let Some(shadow) = style.shadow {
                cx.shadow(sheet, shadow);
            }
            cx.cursor(sheet, CursorIcon::Text);
            cx.semantics(sheet, page_semantics(viewer, i, shown.as_deref()));
            page = Some(sheet.id());
        },
    );
    let (Some(page), Some(content), Some(highlight)) = (page, content, marks) else {
        return;
    };
    // Its images are placed from its left, whatever the app's direction.
    cx.structure(|s| {
        s.store
            .set_layout_direction(page, Some(LayoutDirection::Ltr));
    });
    viewer.rows.borrow_mut().insert(
        i,
        RowNodes {
            row: row.id(),
            page,
            content,
            highlight,
        },
    );
}

/// Apply what the handlers and the viewport's width asked since the last
/// pass.
fn apply(viewer: &Viewer, s: &mut StructureCx<'_>) {
    let pending = viewer.pending.replace(Pending::default());
    let Some(built) = viewer.built.get() else {
        return;
    };
    viewer
        .rows
        .borrow_mut()
        .retain(|_, nodes| s.store.arena().is_live(nodes.page));
    // The pages read since: into the rows showing them.
    let arrived = std::mem::take(&mut *viewer.arrived.borrow_mut());
    for i in arrived {
        let Some(nodes) = viewer.rows.borrow().get(&i).copied() else {
            continue;
        };
        let Some(shown) = viewer.kept(i) else {
            continue;
        };
        if s.store.arena().children(nodes.content).next().is_some() {
            continue;
        }
        let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, nodes.content);
        layers(&mut cx, viewer.sizes[i], &shown);
        s.store.mark_dirty(nodes.content, DirtyClass::LAYOUT);
        s.store
            .set_semantics(nodes.page, page_semantics(viewer, i, Some(&shown)));
    }
    let width = s
        .states
        .env()
        .constraints(built.anchor)
        .and_then(|c| c.max_width)
        .unwrap_or(viewer.width.get());
    let resized = width != viewer.width.get();
    let old_row_w = viewer.width.get().max(viewer.across(viewer.zoom.get()));
    viewer.width.set(width);
    let target = match viewer.target.take() {
        Some((_, at)) if viewer.fit.get() => Some((viewer.fitting(width), at)),
        Some(target) => Some(target),
        None if resized && viewer.fit.get() => Some((viewer.fitting(width), None)),
        None => None,
    };
    if let Some((z, at)) = target
        && (z != viewer.zoom.get() || pending.has(Pending::ZOOM))
    {
        rezoom(viewer, s, built, z, at, old_row_w);
    }
    if pending.has(Pending::LOOKS) {
        let rows = viewer.rows.borrow();
        for (&i, nodes) in rows.iter() {
            if s.store.arena().is_live(nodes.highlight) {
                s.store.set_drawing(nodes.highlight, highlight(viewer, i));
            }
        }
    }
    if pending.has(Pending::REVEAL)
        && let Some(page) = viewer.reveal.take()
        && let Some(list) = s.lists.get_mut(built.viewport)
    {
        list.scroll_to_index(page.min(viewer.count() - 1));
    }
}

/// Show the pages at zoom `z`, keeping the viewport's point `at` (its top
/// middle, when none) on the same point of the same page.
fn rezoom(
    viewer: &Viewer,
    s: &mut StructureCx<'_>,
    built: Built,
    z: f32,
    at: Option<Vec2>,
    old_row_w: f32,
) {
    let width = viewer.width.get();
    let at = at.unwrap_or(Vec2 {
        x: width / 2.0,
        y: 0.0,
    });
    let scroll = s.store.scroll(built.viewport);
    let (page, pt) = viewer.locate(
        Vec2 {
            x: scroll.x + at.x,
            y: scroll.y + at.y,
        },
        old_row_w,
    );
    viewer.zoom.set(z);
    viewer.place_rows();
    let across = viewer.across(z);
    let extents: Vec<f32> = (0..viewer.count()).map(|i| viewer.extent(i, z)).collect();
    if let Some(list) = s.lists.get_mut(built.viewport) {
        list.set_extents(&extents);
    }
    s.store.set_list_across(built.viewport, across);
    for (&i, nodes) in viewer.rows.borrow().iter() {
        let [w, h] = viewer.sizes[i];
        s.store.set_fixed_size(
            nodes.row,
            Sizing {
                width: Length::fill(),
                height: Length::Fixed(extents[i]),
            },
        );
        s.store
            .set_fixed_size(nodes.page, Sizing::fixed(w * z, h * z));
    }
    let kept = viewer.position(page, pt, width.max(across));
    s.store.request_scroll(
        built.viewport,
        ScrollRequest::To(Vec2 {
            x: (kept.x - at.x).max(0.0),
            y: (kept.y - at.y).max(0.0),
        }),
    );
}

fn primary(m: viso::ui::Modifiers) -> bool {
    if primary_is_logo() { m.logo } else { m.control }
}

fn pointer(viewer: &Viewer, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(built) = viewer.built.get() else {
        return;
    };
    if let Some(pinch) = ev.pinch() {
        let Some(viewport) = ev.rect_of(built.viewport) else {
            return;
        };
        let at = Vec2 {
            x: pinch.focal.x - viewport.x,
            y: pinch.focal.y - viewport.y,
        };
        // Samples a frame comes after another, before it applies.
        let base = viewer.target.get().map_or(viewer.zoom.get(), |t| t.0);
        let scale = base * pinch.scale_delta / ACTUAL;
        viewer.zoom_to(ev, PdfZoom::Scale(scale), Some(at));
        ev.stop_propagation();
        return;
    }
    let Some(p) = ev.pointer().copied() else {
        return;
    };
    let at = Vec2 { x: p.x, y: p.y };
    match p.phase {
        PointerPhase::Down if p.buttons.contains(PointerButtons::PRIMARY) => {
            ev.request_focus(built.viewport);
            let clicks = ev.clicks();
            let direct = ev.direct();
            // A finger scrolls; a tap twice selects a word.
            if direct && clicks < 2 {
                return;
            }
            let Some((caret, pt)) = viewer.caret_at(ev, at) else {
                return;
            };
            let unit = match clicks {
                0 | 1 => Unit::Char,
                2 => Unit::Word,
                _ => Unit::Line,
            };
            let range = viewer.unit_at(unit, caret, pt);
            let origin = match viewer.range.get() {
                Some((a, b)) if p.modifiers.shift && unit == Unit::Char => {
                    if caret >= a {
                        (a, a)
                    } else {
                        (b, b)
                    }
                }
                _ => range,
            };
            viewer.select(ev, Some((origin.0.min(range.0), origin.1.max(range.1))));
            if !direct {
                viewer.gesture.set(Gesture::Select { unit, origin });
                ev.capture_pointer(built.viewport);
            }
            ev.stop_propagation();
        }
        PointerPhase::Move => {
            let Gesture::Select { unit, origin } = viewer.gesture.get() else {
                return;
            };
            // Past the viewport's edge, the pages follow the pointer.
            if let Some(viewport) = ev.rect_of(built.viewport) {
                let dy = if at.y < viewport.y {
                    at.y - viewport.y
                } else if at.y > viewport.y + viewport.h {
                    at.y - viewport.y - viewport.h
                } else {
                    0.0
                };
                if dy != 0.0 {
                    ev.scroll(
                        built.viewport,
                        ScrollRequest::By(Vec2 { x: 0.0, y: dy }),
                        viso::ui::ScrollBehavior::Instant,
                    );
                }
            }
            let Some((caret, pt)) = viewer.caret_at(ev, at) else {
                return;
            };
            let range = viewer.unit_at(unit, caret, pt);
            viewer.select(ev, Some((origin.0.min(range.0), origin.1.max(range.1))));
            ev.stop_propagation();
        }
        PointerPhase::Up if viewer.gesture.get() != Gesture::None => {
            viewer.gesture.set(Gesture::None);
            ev.release_pointer();
            ev.stop_propagation();
        }
        _ => {}
    }
}

fn key(viewer: &Viewer, ev: &mut EventCx<'_>) {
    if ev.phase() == DispatchPhase::Capture {
        return;
    }
    let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
        return;
    };
    let primary = primary(k.modifiers);
    let scale = viewer.zoom.get() / ACTUAL;
    match k.shortcut_key() {
        Key::A if primary => viewer.select_all(ev),
        Key::C if primary => {
            let text = viewer.selected_text();
            if !text.is_empty() {
                ev.copy_text(text);
            }
        }
        Key::Equal if primary => viewer.zoom_to(ev, PdfZoom::Scale(scale * STEP), None),
        Key::Minus if primary => viewer.zoom_to(ev, PdfZoom::Scale(scale / STEP), None),
        Key::Digit0 if primary => viewer.zoom_to(ev, PdfZoom::FitWidth, None),
        Key::Escape if viewer.range.get().is_some() => viewer.select(ev, None),
        _ => return,
    }
    ev.stop_propagation();
}

impl Component for PdfView {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let doc = Arc::clone(&self.doc);
        let sizes: Vec<[f32; 2]> = (0..doc.page_count())
            .map(|i| doc.page_size(i).unwrap_or([612.0, 792.0]))
            .collect();
        let widest = sizes.iter().map(|s| s[0]).fold(0.0, f32::max);
        let style = self.style;
        let label = self.label.clone().or_else(|| doc.title());
        let viewer = Rc::new(Viewer {
            doc,
            style,
            sizes,
            widest,
            zoom: Cell::new(ACTUAL),
            fit: Cell::new(self.zoom == PdfZoom::FitWidth),
            width: Cell::new(0.0),
            tops: RefCell::new(Vec::new()),
            shown: RefCell::new(Vec::new()),
            rows: RefCell::new(HashMap::new()),
            range: Cell::new(None),
            gesture: Cell::new(Gesture::None),
            target: Cell::new(None),
            reveal: Cell::new(None),
            built: Cell::new(None),
            pending: Cell::new(Pending::default()),
            reading: RefCell::new(Vec::new()),
            arrived: RefCell::new(Vec::new()),
            on_selection: RefCell::new(self.on_selection.borrow_mut().take()),
        });
        if let PdfZoom::Scale(scale) = self.zoom {
            viewer.zoom.set(viewer.clamp(scale * ACTUAL));
        }
        let revision = cx.state(StateValue::Int(0));
        let rows = Rc::clone(&viewer);
        let count = viewer.count();
        let viewport = cx.virtual_list(
            VirtualListStyle {
                across: true,
                size: style.size,
                overscan: 1,
                estimated_row: 0.0,
                style: BoxStyle::solid(style.background),
                bars: ScrollBars::Auto,
                ..VirtualListStyle::default()
            },
            count,
            move |i, cx| build_row(&rows, i, cx),
        );
        cx.focusable(viewport, true);
        cx.focus_ring(viewport, false);
        cx.count_clicks(viewport);
        cx.pinchable(viewport, true);
        let mut semantics = Semantics::role(Role::Region);
        if let Some(label) = label {
            semantics = semantics.with_label(label);
        }
        cx.semantics(viewport, semantics);
        let on_pointer = Rc::clone(&viewer);
        cx.on_pointer(viewport, move |ev| pointer(&on_pointer, ev));
        let on_key = Rc::clone(&viewer);
        cx.on_key(viewport, move |ev| key(&on_key, ev));
        let id = viewport.id();
        let weak: Weak<Viewer> = Rc::downgrade(&viewer);
        cx.structure(|s| {
            let canvas = s.lists.get(id).map_or(id, |list| list.canvas());
            let anchor = s.states.anchor_env(id, None);
            let width = s
                .states
                .env()
                .constraints(anchor)
                .and_then(|c| c.max_width)
                .unwrap_or(0.0);
            viewer.width.set(width);
            if viewer.fit.get() {
                viewer.zoom.set(viewer.fitting(width));
            }
            viewer.place_rows();
            viewer.built.set(Some(Built {
                viewport: id,
                canvas,
                revision,
                anchor,
            }));
            let z = viewer.zoom.get();
            let extents: Vec<f32> = (0..count).map(|i| viewer.extent(i, z)).collect();
            if let Some(list) = s.lists.get_mut(id) {
                list.set_extents(&extents);
            }
            s.store.set_list_across(id, viewer.across(z));
            let mut deps = vec![revision];
            deps.extend(s.states.anchor_cell(anchor, EnvField::Constraints));
            s.store.add_structure_hook(id, deps, move |s, _| {
                let Some(viewer) = weak.upgrade() else {
                    return;
                };
                if s.store.arena().is_live(id) {
                    apply(&viewer, s);
                }
            });
        });
        let handle: ControlId = match self.handle {
            Some(handle) => handle.0,
            None => ControlId::DETACHED,
        };
        cx.bind_control(handle, id, Rc::new(Parts(Rc::clone(&viewer))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_shows_its_pixels() {
        let (w, h) = (37u32, 11u32);
        let mut rgba = Vec::new();
        let mut s = 7u32;
        for i in 0..w * h {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let b = (s >> 16) as u8;
            // Runs, small steps, larger ones and translucent pixels.
            let px = match i % 7 {
                0 | 1 => [10, 20, 30, 255],
                2 => [11, 19, 31, 255],
                3 => [40, 50, 25, 255],
                4 => [b, b / 2, 255 - b, 255],
                5 => [b, 0, 0, b],
                _ => [0, 0, 0, 0],
            };
            rgba.extend_from_slice(&px);
        }
        let bytes = raster(w, h, &rgba).expect("an image");
        let image = viso_image::decode_raster(&bytes).expect("reads");
        assert_eq!(image.size(), [w as f32, h as f32]);
        let back = image.to_straight_rgba8().unwrap();
        // Opaque pixels come back as they were; translucent ones through
        // the premultiplication.
        for (a, b) in rgba.chunks(4).zip(back.chunks(4)) {
            if a[3] == 255 {
                assert_eq!(a, b);
            } else {
                assert!(a[3].abs_diff(b[3]) <= 1, "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn a_turned_image_is_laid_upright() {
        // Two pixels side by side, turned a quarter: one atop the other.
        let rgba = [1, 1, 1, 255, 2, 2, 2, 255];
        let o = Orient {
            swap: true,
            flip_x: false,
            flip_y: false,
        };
        let (w, h, out) = orient_pixels(2, 1, &rgba, o);
        assert_eq!((w, h), (1, 2));
        assert_eq!(out, rgba);
        let flipped = Orient {
            swap: false,
            flip_x: true,
            flip_y: false,
        };
        let (_, _, out) = orient_pixels(2, 1, &rgba, flipped);
        assert_eq!(out, [2, 2, 2, 255, 1, 1, 1, 255]);
    }
}
