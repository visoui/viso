//! `viso-svg` — the SVG input lane: bytes parsed once into a normalized
//! vector document, with no renderer, so tooling checks an SVG asset without
//! linking one. The renderer lowers the document to its primitives
//! (`viso_render::svg`).
//!
//! The crate owns the whole parse, on std (an SVGZ inflated by `miniz_oxide`):
//!
//! ```text
//! bytes ─► xml ─► css cascade ─► convert ─► tree::Tree
//! ```
//!
//! [`tree::Tree`] is fully normalized — shapes are paths, `<use>`/`<symbol>`/
//! `<switch>` are expanded, units and percentages are resolved, and paint
//! servers, clip paths, masks, markers and filters are in the referencing
//! element's user space. An SVGZ (the document gzipped) is inflated first.
//! External resources (`<image href>`, a `<use>` of another file) are read
//! through the host's [`Resources`] ([`parse_with`]), and so are the glyphs
//! `<text>` draws: the host shapes each run in the faces it finds
//! ([`Resources::shape`]), and the text is laid out here into paths, so it
//! takes paint servers, clips, masks and filters as any shape does. A host
//! that shapes nothing draws no text.

#![forbid(unsafe_op_in_unsafe_fn)]

mod animate;
mod color;
mod convert;
mod css;
mod data_url;
mod filter;
mod geom;
mod gzip;
mod marker;
mod paint;
mod path_data;
mod style;
mod syntax;
mod text;
pub mod tree;
mod xml;

use std::fmt;

/// Why an SVG failed to parse or lower.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvgError {
    /// The bytes are not a valid SVG document.
    Parse(String),
}

impl fmt::Display for SvgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SvgError::Parse(msg) => write!(f, "invalid SVG: {msg}"),
        }
    }
}

impl std::error::Error for SvgError {}

/// Where an SVG's external resources come from: the bytes of an
/// `<image href="photo.png">` and of the document a
/// `<use href="icons.svg#star">` reads, which the host reads (the parse does
/// no IO), and the glyphs of its text. A closure `Fn(&str) -> Option<Vec<u8>>`
/// is one that shapes no text.
pub trait Resources {
    /// The bytes `href` names, as the document wrote it, or `None` for one
    /// not to read.
    fn fetch(&self, href: &str) -> Option<Vec<u8>>;

    /// `text` shaped left to right in a face of `font`, or `None` when the
    /// host finds none (the run is not drawn).
    fn shape(&self, font: &FontQuery<'_>, text: &str) -> Option<ShapedText> {
        let _ = (font, text);
        None
    }
}

/// The face a run of text asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontQuery<'a> {
    /// The families in order of preference, as `font-family` names them,
    /// unquoted; the generic ones are `serif`, `sans-serif`, `monospace`,
    /// `cursive`, `fantasy` and `system-ui`.
    pub families: &'a [&'a str],
    /// CSS weight, 1 to 1000 (400 regular, 700 bold).
    pub weight: u16,
    /// Italic or oblique.
    pub italic: bool,
}

/// A run of text as a face shapes it, in em units.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedText {
    /// The glyphs, left to right.
    pub glyphs: Vec<ShapedGlyph>,
    /// The face's ascender, above the baseline (positive).
    pub ascent: f32,
    /// The face's descender, below the baseline (negative).
    pub descent: f32,
}

/// A glyph of a [`ShapedText`], in em units.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapedGlyph {
    /// The byte offset in the run's text where the glyph's cluster starts.
    pub cluster: u32,
    /// How far the pen moves past it.
    pub advance: f32,
    /// Where it sits off the pen, y down.
    pub offset: (f32, f32),
    /// Its outline, y down, the pen at the origin and the baseline at
    /// `y = 0`; shared by every use of the glyph.
    pub outline: std::sync::Arc<tree::PathData>,
}

impl<F: Fn(&str) -> Option<Vec<u8>>> Resources for F {
    fn fetch(&self, href: &str) -> Option<Vec<u8>> {
        self(href)
    }
}

/// [`parse`], its external resources read through `resources`.
///
/// # Errors
///
/// Bytes that are not a valid SVG document.
pub fn parse_with(bytes: &[u8], resources: &dyn Resources) -> Result<tree::Tree, SvgError> {
    tree::Tree::from_data_with(bytes, Some(resources)).map_err(|e| SvgError::Parse(e.to_string()))
}

/// Parse SVG `bytes` into its normalized [`tree::Tree`].
///
/// # Errors
///
/// Bytes that are not a valid SVG document.
pub fn parse(bytes: &[u8]) -> Result<tree::Tree, SvgError> {
    tree::Tree::from_data(bytes).map_err(|e| SvgError::Parse(e.to_string()))
}
