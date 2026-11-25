//! A document's outline: the bookmarks a reader lists beside its pages,
//! each going to a place on a page, nested under one another.
//!
//! [`Outline`] is both what [`Document::outline`](crate::Document::outline)
//! writes and what [`read::Document::outline`](crate::read::Document::outline)
//! reads. Positions are in points from the page's top-left, `y` down, as
//! the rest of the crate measures a page.

use std::io::Write;

use viso::render::Rect;

use crate::object::{Ref, Writer, num, text};

/// One bookmark and those under it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Outline {
    pub title: String,
    /// Where it goes; `None` for one that goes nowhere.
    pub dest: Option<Destination>,
    /// Its title's color, sRGB.
    pub color: Option<[f32; 3]>,
    pub bold: bool,
    pub italic: bool,
    /// Whether those under it show at first.
    pub open: bool,
    pub children: Vec<Outline>,
}

impl Outline {
    /// A bookmark titled `title` going to `dest`.
    pub fn new(title: impl Into<String>, dest: Destination) -> Outline {
        Outline {
            title: title.into(),
            dest: Some(dest),
            ..Outline::default()
        }
    }

    /// With `children` under it, shown at first.
    pub fn children(mut self, children: Vec<Outline>) -> Outline {
        self.children = children;
        self.open = true;
        self
    }
}

/// A place in the document: a page and how it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Destination {
    /// The page's index, from 0.
    pub page: usize,
    pub fit: Fit,
}

impl Destination {
    /// Page `page` from `top` points below its top edge down, at the zoom
    /// the reader has.
    pub fn at(page: usize, top: f32) -> Destination {
        Destination {
            page,
            fit: Fit::Xyz {
                left: None,
                top: Some(top),
                zoom: None,
            },
        }
    }

    /// Page `page`, whole.
    pub fn page(page: usize) -> Destination {
        Destination {
            page,
            fit: Fit::Page,
        }
    }
}

/// How a destination shows its page. A position left `None` keeps the
/// reader's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// The point `left`, `top` at the window's top-left, at `zoom`.
    Xyz {
        left: Option<f32>,
        top: Option<f32>,
        zoom: Option<f32>,
    },
    /// The whole page in the window.
    Page,
    /// The page's width in the window, `top` at its top.
    Width { top: Option<f32> },
    /// The page's height in the window, `left` at its left.
    Height { left: Option<f32> },
    /// The box `rect` in the window.
    Rect(Rect),
    /// The page's content in the window.
    Bounds,
    /// Its content's width, `top` at the window's top.
    BoundsWidth { top: Option<f32> },
    /// Its content's height, `left` at the window's left.
    BoundsHeight { left: Option<f32> },
}

/// Appends `dest` as an explicit destination on `page`, of height `height`.
pub(crate) fn write_dest(out: &mut Vec<u8>, dest: &Destination, page: Ref, height: f32) {
    let opt = |out: &mut Vec<u8>, v: Option<f32>| match v {
        Some(v) => num(out, v),
        None => out.extend_from_slice(b"null"),
    };
    let y = |top: Option<f32>| top.map(|t| height - t);
    out.push(b'[');
    page.put(out);
    match dest.fit {
        Fit::Xyz { left, top, zoom } => {
            out.extend_from_slice(b"/XYZ ");
            opt(out, left);
            out.push(b' ');
            opt(out, y(top));
            out.push(b' ');
            opt(out, zoom);
        }
        Fit::Page => out.extend_from_slice(b"/Fit"),
        Fit::Width { top } => {
            out.extend_from_slice(b"/FitH ");
            opt(out, y(top));
        }
        Fit::Height { left } => {
            out.extend_from_slice(b"/FitV ");
            opt(out, left);
        }
        Fit::Rect(r) => {
            out.extend_from_slice(b"/FitR");
            for v in [r.x, height - (r.y + r.h), r.x + r.w, height - r.y] {
                out.push(b' ');
                num(out, v);
            }
        }
        Fit::Bounds => out.extend_from_slice(b"/FitB"),
        Fit::BoundsWidth { top } => {
            out.extend_from_slice(b"/FitBH ");
            opt(out, y(top));
        }
        Fit::BoundsHeight { left } => {
            out.extend_from_slice(b"/FitBV ");
            opt(out, left);
        }
    }
    out.push(b']');
}

/// How many items show under `items` while their parent is open.
fn visible(items: &[Outline]) -> usize {
    items
        .iter()
        .map(|i| 1 + if i.open { visible(&i.children) } else { 0 })
        .sum()
}

/// Writes the outline `items` over pages `pages` of heights `heights`; its
/// root, `None` for no items.
pub(crate) fn write(
    w: &mut Writer,
    items: &[Outline],
    pages: &[Ref],
    heights: &[f32],
) -> Option<Ref> {
    if items.is_empty() {
        return None;
    }
    let root = w.alloc();
    let (first, last) = write_level(w, items, root, pages, heights);
    let count = visible(items);
    w.obj(root, |out| {
        out.extend_from_slice(b"<</Type/Outlines/First ");
        first.put(out);
        out.extend_from_slice(b"/Last ");
        last.put(out);
        let _ = write!(out, "/Count {count}>>");
    });
    Some(root)
}

/// Writes `items` as the kids of `parent`; the first and the last.
fn write_level(
    w: &mut Writer,
    items: &[Outline],
    parent: Ref,
    pages: &[Ref],
    heights: &[f32],
) -> (Ref, Ref) {
    let refs: Vec<Ref> = items.iter().map(|_| w.alloc()).collect();
    for (i, item) in items.iter().enumerate() {
        let kids = (!item.children.is_empty())
            .then(|| write_level(w, &item.children, refs[i], pages, heights));
        w.obj(refs[i], |out| {
            out.extend_from_slice(b"<</Title");
            text(out, &item.title);
            out.extend_from_slice(b"/Parent ");
            parent.put(out);
            if i > 0 {
                out.extend_from_slice(b"/Prev ");
                refs[i - 1].put(out);
            }
            if let Some(next) = refs.get(i + 1) {
                out.extend_from_slice(b"/Next ");
                next.put(out);
            }
            if let Some((first, last)) = kids {
                out.extend_from_slice(b"/First ");
                first.put(out);
                out.extend_from_slice(b"/Last ");
                last.put(out);
                let n = visible(&item.children) as i64;
                let _ = write!(out, "/Count {}", if item.open { n } else { -n });
            }
            if let Some(dest) = &item.dest
                && let Some(&page) = pages.get(dest.page)
            {
                out.extend_from_slice(b"/Dest");
                write_dest(out, dest, page, heights[dest.page]);
            }
            if let Some(c) = item.color {
                out.extend_from_slice(b"/C[");
                for (k, v) in c.into_iter().enumerate() {
                    if k > 0 {
                        out.push(b' ');
                    }
                    num(out, v.clamp(0.0, 1.0));
                }
                out.push(b']');
            }
            let flags = u8::from(item.italic) | u8::from(item.bold) << 1;
            if flags != 0 {
                let _ = write!(out, "/F {flags}");
            }
            out.extend_from_slice(b">>");
        });
    }
    (refs[0], *refs.last().expect("a level has items"))
}
