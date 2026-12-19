//! Reading PDF documents: a file opened ([`Document`]) and each of its pages
//! read into what it draws ([`Page`]) — filled and stroked paths in page
//! space, text as the outlines of its fonts' glyphs, images — and the text
//! a reader selects and copies ([`TextLayer`]).
//!
//! The reader takes what PDF files are in practice: cross-reference tables
//! and streams, object streams, incremental updates, and files whose
//! cross-reference is broken, recovered by a scan; documents encrypted with
//! the standard handler (RC4, AES-128 and AES-256), opened with an empty or
//! a given password; Flate, LZW, ASCII and run-length filters with their
//! predictors; fonts embedded as TrueType, OpenType, CFF or Type 1 programs
//! or drawn by Type 3 procedures, and those not embedded drawn in faces
//! standing in ([`Substitutes`]); device, CIE-based, indexed, separation and
//! DeviceN colors; forms, images with their masks, optional content and
//! annotations' appearances.
//!
//! A tagged document's logical structure reads as a [`StructTree`]
//! ([`Document::structure`]), the text of each marked-content sequence as
//! [`MarkedText`], and its whole text in the order the structure gives
//! ([`Document::text_blocks`], [`Document::text`]) — or, untagged, each
//! page's content order. [`Document::outline`] reads its bookmarks, their
//! destinations resolved to a page and a place on it.
//!
//! Clips are kept as boxes: a mark the clip hides is left out, one it cuts
//! carries the box of the clip it shows within, and text the clip hides is
//! not in the text layer. Shadings stand in as their middle color, colored
//! tilings as the average of their tile, uncolored ones as their color.
//!
//! What it leaves out: clips' exact outlines, the gradients of shadings and
//! the repeats of tilings, blend modes and soft masks of groups, and the
//! image codecs other than JPEG, whose bytes go as they are to the app's
//! decoder.
//!
//! ```no_run
//! let bytes = std::fs::read("report.pdf").unwrap();
//! let doc = viso_pdf::read::Document::parse(bytes).unwrap();
//! let page = doc.page(0).unwrap();
//! println!("{} marks; it reads: {}", page.marks.len(), page.text.text);
//! ```

mod cmap;
mod color;
mod crypt;
mod document;
mod encoding;
mod filter;
mod font;
mod image;
mod interp;
mod outline;
mod structure;
mod substitute;
mod syntax;
mod text;
mod tree;
mod type1;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

pub use document::{Document, ReadError};
pub use image::{PageImage, Pixels};
pub use interp::Mark;
pub use structure::{MarkedText, StructElement, StructKid, StructTree, TextBlock};
pub use substitute::{Family, Substitutes};
pub use text::{TextChar, TextLayer, TextLine};

pub use crate::outline::{Destination, Fit, Outline};
pub use crate::tag::StructType;

use font::Font;
use syntax::Object;

/// What a document keeps of what its pages read: fonts and images by object.
#[derive(Default)]
pub(crate) struct Caches {
    fonts: Mutex<HashMap<u32, Arc<Font>>>,
    images: Mutex<ImageCache>,
    off: OnceLock<Arc<HashSet<u32>>>,
}

/// The bytes of decoded images a document keeps for pages read later.
const IMAGE_BUDGET: usize = 256 << 20;

/// Images read, by object, kept to [`IMAGE_BUDGET`]: the least lately used
/// leave first, and one bigger than the whole budget is not kept.
#[derive(Default)]
pub(crate) struct ImageCache {
    /// Each image, what it holds in bytes, and when it was last used.
    map: HashMap<u32, (Option<Arc<PageImage>>, usize, u64)>,
    clock: u64,
    bytes: usize,
}

impl ImageCache {
    /// Object `num`'s image, if read: `Some(None)` when it did not decode.
    pub(crate) fn get(&mut self, num: u32) -> Option<Option<Arc<PageImage>>> {
        self.clock += 1;
        let e = self.map.get_mut(&num)?;
        e.2 = self.clock;
        Some(e.0.clone())
    }

    pub(crate) fn insert(&mut self, num: u32, image: Option<Arc<PageImage>>) {
        let bytes = image.as_ref().map_or(0, |i| match &i.pixels {
            Pixels::Rgba(p) | Pixels::Jpeg(p) => p.len(),
        });
        if bytes > IMAGE_BUDGET {
            return;
        }
        self.clock += 1;
        if let Some((_, old, _)) = self.map.insert(num, (image, bytes, self.clock)) {
            self.bytes -= old;
        }
        self.bytes += bytes;
        while self.bytes > IMAGE_BUDGET {
            let Some((&oldest, _)) = self.map.iter().min_by_key(|(_, e)| e.2) else {
                break;
            };
            if let Some((_, b, _)) = self.map.remove(&oldest) {
                self.bytes -= b;
            }
        }
    }
}

/// A page read.
#[derive(Debug, Clone)]
pub struct Page {
    /// Its size in points, its rotation applied.
    pub size: [f32; 2],
    /// What it draws, in paint order, in points from its top-left.
    pub marks: Vec<Mark>,
    /// Its text.
    pub text: TextLayer,
}

impl Document {
    /// Draw the text of fonts the document does not embed in `subs` (the
    /// platform's faces by default). Set before any page is read: a font
    /// once read keeps its faces.
    pub fn with_substitutes(mut self, subs: Substitutes) -> Self {
        self.substitutes = subs;
        self
    }

    /// How many pages it has.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Page `index`'s size in points, its rotation applied.
    pub fn page_size(&self, index: usize) -> Option<[f32; 2]> {
        Some(interp::page_matrix(self.pages.get(index)?).1)
    }

    /// Read page `index`.
    pub fn page(&self, index: usize) -> Option<Page> {
        let (size, marks, glyphs) = self.run_page(index)?;
        Some(Page {
            size,
            marks,
            text: TextLayer::new(glyphs),
        })
    }

    /// Page `index`'s content run: its size, its marks and its text's
    /// glyphs.
    pub(crate) fn run_page(&self, index: usize) -> Option<([f32; 2], Vec<Mark>, Vec<text::Glyph>)> {
        let node = self.pages.get(index)?;
        let (base, size) = interp::page_matrix(node);
        let off = Arc::clone(
            self.cache
                .off
                .get_or_init(|| Arc::new(interp::off_groups(self))),
        );
        let mut run = interp::Interp::new(self, base, [0.0, 0.0, size[0], size[1]], off);
        let dict = node.dict.as_dict()?;
        let content = self.contents(dict);
        let res = node
            .resources
            .as_ref()
            .map(|r| Arc::new(self.resolve(r).clone()));
        run.run(&content, res);
        run.annotations(dict);
        Some((size, run.marks, run.glyphs))
    }

    /// Each page's index by its object's number.
    pub(crate) fn page_numbers(&self) -> HashMap<u32, usize> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(i, p)| Some((p.num?, i)))
            .collect()
    }

    /// A page's content streams, decoded and joined.
    fn contents(&self, page: &syntax::Dict) -> Vec<u8> {
        let Some(c) = self.lookup(page, "Contents") else {
            return Vec::new();
        };
        match &*c {
            Object::Stream(s) => self.decode(s).bytes,
            Object::Array(parts) => {
                let mut out = Vec::new();
                for p in parts {
                    if let Some(s) = self.resolve(p).as_stream() {
                        out.extend(self.decode(s).bytes);
                        out.push(b'\n');
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// The document's title, from its information dictionary.
    pub fn title(&self) -> Option<String> {
        let info = self.lookup(self.trailer(), "Info")?;
        let title = self.lookup(info.as_dict()?, "Title")?;
        let t = syntax::text_string(title.as_str()?);
        (!t.trim().is_empty()).then_some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(bytes: usize) -> Option<Arc<PageImage>> {
        Some(Arc::new(PageImage {
            width: 1,
            height: 1,
            pixels: Pixels::Rgba(vec![0; bytes].into()),
        }))
    }

    #[test]
    fn the_image_cache_keeps_to_its_budget_dropping_the_least_lately_used() {
        let mut c = ImageCache::default();
        let third = IMAGE_BUDGET / 3;
        c.insert(1, image(third));
        c.insert(2, image(third));
        c.insert(3, image(third));
        assert!(c.get(1).is_some(), "1 is used again");
        c.insert(4, image(third));
        assert!(c.get(2).is_none(), "2 was the least lately used");
        assert!(c.get(1).is_some() && c.get(3).is_some() && c.get(4).is_some());
        assert!(c.bytes <= IMAGE_BUDGET);
        c.insert(5, image(IMAGE_BUDGET + 1));
        assert!(c.get(5).is_none(), "too big to keep");
        c.insert(6, None);
        assert!(matches!(c.get(6), Some(None)), "a failed decode is kept");
    }
}
