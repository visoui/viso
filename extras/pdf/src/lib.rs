//! `viso-pdf` — PDF documents of Viso views, drawn from the renderer's
//! primitives.
//!
//! [`export`] writes a view as a document (see [`Pdf`]): its pages come from
//! the core's [paged capture](viso::paged), and the writer below draws them.
//!
//! A [`Document`] takes pages of [`Draw`]s — the primitives a paint walk
//! emits, with text handed over as [`TextRun`]s of positioned glyphs — and
//! writes a PDF 1.7 file of them:
//!
//! - boxes, rounded boxes, ellipses, capsules, lines, paths and meshes as
//!   vector paths and shadings, their borders and strokes exact;
//! - gradients as smooth shadings, linear and radial native, sweeps as fine
//!   triangle fans, each sampled from the renderer's own ramp so the stops
//!   interpolate as on screen;
//! - text as Type 3 fonts built from each glyph's outline, mapped back to
//!   the text it shows, so a reader selects, searches and copies it;
//! - layers as clips, translucent and blended layers as transparency
//!   groups, color effects folded into every color they cover;
//! - what has no vector form — images, shadows, programs, scenes — drawn by
//!   the [`PageSource`] into a raster at the document's resolution.
//!
//! Positions are in content pixels; a [`PagePart`] maps a slice of them
//! onto the paper. Glyphs and rasters come from the [`PageSource`] the caller
//! implements, as they are first drawn; a glyph is written once however many
//! pages show it, and a raster once per distinct primitive.
//!
//! A document may be tagged: [`Document::tag`] adds the elements of its
//! logical structure ([`Tag`]), [`Document::page_tagged`] puts stretches of
//! a page's draws under them ([`Marked`]), and the file carries the
//! structure tree assistive readers and text extraction follow, the content
//! no element holds marked as an artifact. [`Document::outline`] gives it
//! the bookmarks a reader lists ([`Outline`]).
//!
//! The other way, [`read`] opens a PDF file and reads each page into the
//! paths, glyph outlines and images it draws, with the text on it; and
//! [`pdf_view`] shows a read document — its pages in a scrolling column,
//! built as they come into view, zoomed and selected like a reader's.

#![forbid(unsafe_code)]

mod content;
mod export;
mod font;
mod image;
mod object;
mod outline;
mod paint;
pub mod read;
mod shading;
mod tag;
mod view;

use std::collections::HashMap;
use std::io::Write;

pub use viso::math::Affine2;
pub use viso::paged::{Draw, Glyph, GlyphShape, PagePart, PageSource, Raster, TextGlyph, TextRun};
pub use viso::render::{PathCmd, Point, Primitive, Rect, Rgba};

pub use crate::export::{Margins, PageNumber, PageSize, Pdf, export, keep_together, page_break};
use crate::font::Fonts;
use crate::object::{Ref, Writer, text};
pub use crate::outline::{Destination, Fit, Outline};
pub use crate::tag::{Marked, StructId, StructType, Tag};
pub use crate::view::{
    PdfCaret, PdfHandle, PdfSelection, PdfView, PdfViewStyle, PdfZoom, pdf_view,
};

/// What a document says about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    /// The app that made it.
    pub creator: Option<String>,
    /// Its language, a BCP 47 tag.
    pub lang: Option<String>,
}

/// The resolution rasters are drawn at by default, in pixels per inch.
pub const RASTER_DPI: f32 = 300.0;

/// The largest side a raster has, in pixels.
const RASTER_MAX: f32 = 8192.0;

/// A PDF document being written.
pub struct Document {
    w: Writer,
    pages_at: Ref,
    pages: Vec<Ref>,
    /// Each page's height in points.
    heights: Vec<f32>,
    info: Info,
    fonts: Fonts,
    /// The graphics states written, by what they set.
    states: HashMap<paint::StateKey, Ref>,
    /// The rasters written, by the primitive they show.
    rasters: Vec<(Primitive, Rect, Ref)>,
    raster_dpi: f32,
    /// The logical structure, once an element is tagged.
    structure: Option<tag::Structure>,
    outline: Vec<Outline>,
}

impl Document {
    pub fn new(info: Info) -> Document {
        let mut w = Writer::new();
        let pages_at = w.alloc();
        Document {
            w,
            pages_at,
            pages: Vec::new(),
            heights: Vec::new(),
            info,
            fonts: Fonts::default(),
            states: HashMap::new(),
            rasters: Vec::new(),
            raster_dpi: RASTER_DPI,
            structure: None,
            outline: Vec::new(),
        }
    }

    /// Draws rasters at `dpi` pixels per inch from now on.
    pub fn set_raster_dpi(&mut self, dpi: f32) {
        self.raster_dpi = dpi.clamp(36.0, 1200.0);
    }

    /// The pages added so far.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Adds a page of paper `size` (in points) showing `parts`, in order,
    /// what they draw besides primitives from `source`.
    pub fn page(&mut self, size: [f32; 2], parts: &[PagePart<'_>], source: &mut dyn PageSource) {
        self.page_tagged(size, parts, source, &[]);
    }

    /// Adds a structure element described by `tag`, the last kid of
    /// `parent` or, for `None`, of the structure tree's root. The document
    /// is tagged from its first element on: tag before adding the pages
    /// whose content the elements hold. An element's kids are in the order
    /// they come: an element when it is tagged, a stretch of content when
    /// its page is added.
    pub fn tag(&mut self, parent: Option<StructId>, tag: Tag) -> StructId {
        let w = &mut self.w;
        self.structure
            .get_or_insert_with(|| tag::Structure::new(w))
            .add(w, parent, tag)
    }

    /// Adds a page as [`Document::page`] does, each stretch of draws
    /// `marks` names put under its element as marked content. On a tagged
    /// document the content no stretch holds is marked as an artifact:
    /// headers, footers, decoration.
    pub fn page_tagged(
        &mut self,
        size: [f32; 2],
        parts: &[PagePart<'_>],
        source: &mut dyn PageSource,
        marks: &[Marked],
    ) {
        let page = self.w.alloc();
        let contents = self.w.alloc();
        let resources = self.w.alloc();
        let tagged = self.structure.is_some();
        let mut used = paint::Used::default();
        let mut mcids = Vec::new();
        let mut body = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            let raster_scale = (self.raster_dpi / 72.0 * part.scale).max(0.1);
            let tags = tagged.then_some(paint::PageTags {
                page,
                part: index,
                marks,
                mcids: &mut mcids,
            });
            let mut painter =
                paint::Painter::new(self, source, part, size, resources, raster_scale, &mut used);
            body.extend_from_slice(&painter.page(part.draws, tags));
        }
        let parents = match &mut self.structure {
            Some(s) if !mcids.is_empty() => Some(s.parent_key(mcids)),
            _ => None,
        };
        self.w.stream(contents, |_| {}, &body);
        self.w.obj(resources, |out| used.write(out));
        let [w, h] = size;
        let pages_at = self.pages_at;
        self.w.obj(page, |out| {
            out.extend_from_slice(b"<</Type/Page/Parent ");
            pages_at.put(out);
            out.extend_from_slice(b"/MediaBox[0 0 ");
            object::num(out, w);
            out.push(b' ');
            object::num(out, h);
            out.extend_from_slice(b"]/Resources ");
            resources.put(out);
            out.extend_from_slice(b"/Contents ");
            contents.put(out);
            if let Some(key) = parents {
                let _ = write!(out, "/StructParents {key}");
            }
            if tagged {
                out.extend_from_slice(b"/Tabs/S");
            }
            out.extend_from_slice(b"/Group<</S/Transparency/CS/DeviceRGB/I true>>>>");
        });
        self.pages.push(page);
        self.heights.push(h);
    }

    /// Gives the document the bookmarks `items`, in place of any it had.
    /// A bookmark going to a page the document does not have goes nowhere.
    pub fn outline(&mut self, items: Vec<Outline>) {
        self.outline = items;
    }

    /// The finished file.
    pub fn finish(mut self) -> Vec<u8> {
        let fonts = std::mem::take(&mut self.fonts);
        fonts.write(&mut self.w);
        let pages = std::mem::take(&mut self.pages);
        self.w.obj(self.pages_at, |out| {
            out.extend_from_slice(b"<</Type/Pages/Kids[");
            for page in &pages {
                page.put(out);
                out.push(b' ');
            }
            let _ = write!(out, "]/Count {}>>", pages.len());
        });
        let outline = outline::write(&mut self.w, &self.outline, &pages, &self.heights);
        let structure = self.structure.take().map(|s| s.write(&mut self.w));
        let catalog = self.w.alloc();
        let pages_at = self.pages_at;
        let lang = self.info.lang.clone();
        self.w.obj(catalog, |out| {
            out.extend_from_slice(b"<</Type/Catalog/Pages ");
            pages_at.put(out);
            if let Some(lang) = &lang {
                out.extend_from_slice(b"/Lang");
                text(out, lang);
            }
            if let Some(root) = structure {
                out.extend_from_slice(b"/StructTreeRoot ");
                root.put(out);
                out.extend_from_slice(b"/MarkInfo<</Marked true>>");
            }
            if let Some(root) = outline {
                out.extend_from_slice(b"/Outlines ");
                root.put(out);
                out.extend_from_slice(b"/PageMode/UseOutlines");
            }
            out.extend_from_slice(b"/ViewerPreferences<</DisplayDocTitle true>>>>");
        });
        let info = self.w.alloc();
        let fields = [
            ("Title", self.info.title.as_deref()),
            ("Author", self.info.author.as_deref()),
            ("Subject", self.info.subject.as_deref()),
            ("Keywords", self.info.keywords.as_deref()),
            ("Creator", self.info.creator.as_deref()),
            ("Producer", Some("Viso")),
        ];
        self.w.obj(info, |out| {
            out.extend_from_slice(b"<<");
            for (key, value) in fields {
                if let Some(value) = value {
                    let _ = write!(out, "/{key}");
                    text(out, value);
                }
            }
            out.extend_from_slice(b">>");
        });
        self.w.finish(catalog, info)
    }
}

#[cfg(test)]
mod tests;
