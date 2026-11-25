//! Tagged PDF: the logical structure of a document — headings, paragraphs,
//! lists, tables, figures — over the content its pages draw.
//!
//! [`StructType`] names an element's kind for both the writer and the
//! reader. Writing, a [`Tag`] describes one element given to
//! [`Document::tag`](crate::Document::tag), and a [`Marked`] puts a stretch
//! of a page's draws under it; the document then carries a structure tree,
//! a parent tree mapping each marked-content identifier back to its
//! element, and marks the content no element holds as an artifact.

use std::io::Write;
use std::ops::Range;

use crate::object::{Ref, Writer, name, text};

/// The kind of a structure element: a standard structure type, or one of
/// the document's own that maps to none.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StructType {
    Document,
    DocumentFragment,
    Part,
    Art,
    Sect,
    Div,
    Aside,
    BlockQuote,
    Caption,
    Toc,
    Toci,
    Index,
    NonStruct,
    Private,
    Title,
    P,
    H,
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    L,
    Li,
    Lbl,
    LBody,
    Table,
    Tr,
    Th,
    Td,
    THead,
    TBody,
    TFoot,
    Span,
    Quote,
    Note,
    FeNote,
    Reference,
    BibEntry,
    Code,
    Link,
    Annot,
    Ruby,
    Rb,
    Rt,
    Rp,
    Warichu,
    Wt,
    Wp,
    Em,
    Strong,
    Sub,
    Figure,
    Formula,
    Form,
    Artifact,
    /// A type no role map takes to a standard one.
    Other(String),
}

/// The standard types and their names in a file.
const NAMES: &[(StructType, &str)] = &[
    (StructType::Document, "Document"),
    (StructType::DocumentFragment, "DocumentFragment"),
    (StructType::Part, "Part"),
    (StructType::Art, "Art"),
    (StructType::Sect, "Sect"),
    (StructType::Div, "Div"),
    (StructType::Aside, "Aside"),
    (StructType::BlockQuote, "BlockQuote"),
    (StructType::Caption, "Caption"),
    (StructType::Toc, "TOC"),
    (StructType::Toci, "TOCI"),
    (StructType::Index, "Index"),
    (StructType::NonStruct, "NonStruct"),
    (StructType::Private, "Private"),
    (StructType::Title, "Title"),
    (StructType::P, "P"),
    (StructType::H, "H"),
    (StructType::H1, "H1"),
    (StructType::H2, "H2"),
    (StructType::H3, "H3"),
    (StructType::H4, "H4"),
    (StructType::H5, "H5"),
    (StructType::H6, "H6"),
    (StructType::L, "L"),
    (StructType::Li, "LI"),
    (StructType::Lbl, "Lbl"),
    (StructType::LBody, "LBody"),
    (StructType::Table, "Table"),
    (StructType::Tr, "TR"),
    (StructType::Th, "TH"),
    (StructType::Td, "TD"),
    (StructType::THead, "THead"),
    (StructType::TBody, "TBody"),
    (StructType::TFoot, "TFoot"),
    (StructType::Span, "Span"),
    (StructType::Quote, "Quote"),
    (StructType::Note, "Note"),
    (StructType::FeNote, "FENote"),
    (StructType::Reference, "Reference"),
    (StructType::BibEntry, "BibEntry"),
    (StructType::Code, "Code"),
    (StructType::Link, "Link"),
    (StructType::Annot, "Annot"),
    (StructType::Ruby, "Ruby"),
    (StructType::Rb, "RB"),
    (StructType::Rt, "RT"),
    (StructType::Rp, "RP"),
    (StructType::Warichu, "Warichu"),
    (StructType::Wt, "WT"),
    (StructType::Wp, "WP"),
    (StructType::Em, "Em"),
    (StructType::Strong, "Strong"),
    (StructType::Sub, "Sub"),
    (StructType::Figure, "Figure"),
    (StructType::Formula, "Formula"),
    (StructType::Form, "Form"),
    (StructType::Artifact, "Artifact"),
];

impl StructType {
    /// The standard type named `name`, `None` for a name of no standard
    /// type.
    pub fn standard(name: &str) -> Option<StructType> {
        NAMES
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(t, _)| t.clone())
    }

    /// Its name in a file.
    pub fn name(&self) -> &str {
        match self {
            StructType::Other(name) => name,
            standard => NAMES
                .iter()
                .find(|(t, _)| t == standard)
                .map_or("NonStruct", |(_, n)| n),
        }
    }

    /// Whether it is a heading, of any level.
    pub fn is_heading(&self) -> bool {
        matches!(
            self,
            StructType::H
                | StructType::H1
                | StructType::H2
                | StructType::H3
                | StructType::H4
                | StructType::H5
                | StructType::H6
        )
    }
}

/// A structure element to write: its kind and what it says of itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Tag {
    pub kind: StructType,
    /// The document's own name for it, mapped to `kind` by the role map.
    pub role: Option<String>,
    /// Its title.
    pub title: Option<String>,
    /// A description of what it shows: a figure's, a formula's.
    pub alt: Option<String>,
    /// The text it reads as, in place of what its content shows.
    pub actual_text: Option<String>,
    /// Its language, a BCP 47 tag, where it differs from the document's.
    pub lang: Option<String>,
}

impl Tag {
    pub fn new(kind: StructType) -> Tag {
        Tag {
            kind,
            role: None,
            title: None,
            alt: None,
            actual_text: None,
            lang: None,
        }
    }

    pub fn role(mut self, role: impl Into<String>) -> Tag {
        self.role = Some(role.into());
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Tag {
        self.title = Some(title.into());
        self
    }

    pub fn alt(mut self, alt: impl Into<String>) -> Tag {
        self.alt = Some(alt.into());
        self
    }

    pub fn actual_text(mut self, text: impl Into<String>) -> Tag {
        self.actual_text = Some(text.into());
        self
    }

    pub fn lang(mut self, lang: impl Into<String>) -> Tag {
        self.lang = Some(lang.into());
        self
    }
}

/// A structure element written, as [`Document::tag`](crate::Document::tag)
/// answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StructId(pub(crate) u32);

/// A stretch of a page's draws put under a structure element: draws
/// `draws` of the page's part `part`.
///
/// A stretch is marked whole layers at a time: one that starts or ends
/// inside a layer it does not wholly hold is widened to that layer. Where
/// stretches overlap, the first keeps the draws they share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marked {
    pub part: usize,
    pub draws: Range<usize>,
    pub tag: StructId,
}

/// One of an element's kids, in logical order.
enum Kid {
    Elem(StructId),
    /// A marked-content sequence of page `page`'s content, or of the form
    /// `stream` drawn on it.
    Content {
        page: Ref,
        stream: Option<Ref>,
        mcid: u32,
    },
}

struct Elem {
    at: Ref,
    parent: Option<StructId>,
    tag: Tag,
    kids: Vec<Kid>,
    /// The page its first content is on.
    page: Option<Ref>,
}

/// The structure being written.
pub(crate) struct Structure {
    root: Ref,
    elems: Vec<Elem>,
    top: Vec<StructId>,
    /// The parent tree: by key, the element each marked-content
    /// identifier of one stream belongs to.
    parents: Vec<Vec<StructId>>,
}

impl Structure {
    pub(crate) fn new(w: &mut Writer) -> Structure {
        Structure {
            root: w.alloc(),
            elems: Vec::new(),
            top: Vec::new(),
            parents: Vec::new(),
        }
    }

    /// Adds an element described by `tag` as `parent`'s last kid, or the
    /// tree's.
    pub(crate) fn add(&mut self, w: &mut Writer, parent: Option<StructId>, tag: Tag) -> StructId {
        let id = StructId(self.elems.len() as u32);
        let parent = parent.filter(|p| (p.0 as usize) < self.elems.len());
        match parent {
            Some(p) => self.elems[p.0 as usize].kids.push(Kid::Elem(id)),
            None => self.top.push(id),
        }
        self.elems.push(Elem {
            at: w.alloc(),
            parent,
            tag,
            kids: Vec::new(),
            page: None,
        });
        id
    }

    /// Whether `id` names an element of this document.
    pub(crate) fn has(&self, id: StructId) -> bool {
        (id.0 as usize) < self.elems.len()
    }

    /// The name an element's marked content is tagged with.
    pub(crate) fn tag_name(&self, id: StructId) -> &str {
        let tag = &self.elems[id.0 as usize].tag;
        tag.role.as_deref().unwrap_or_else(|| tag.kind.name())
    }

    /// Gives `id` the marked content `mcid` of page `page`'s content, or of
    /// the form `stream`.
    pub(crate) fn mark(&mut self, id: StructId, page: Ref, stream: Option<Ref>, mcid: u32) {
        let elem = &mut self.elems[id.0 as usize];
        elem.page.get_or_insert(page);
        elem.kids.push(Kid::Content { page, stream, mcid });
    }

    /// The parent-tree key of a stream whose marked content `mcids` holds,
    /// the element of each identifier in order.
    pub(crate) fn parent_key(&mut self, mcids: Vec<StructId>) -> u32 {
        self.parents.push(mcids);
        self.parents.len() as u32 - 1
    }

    /// Writes the tree; its root.
    pub(crate) fn write(self, w: &mut Writer) -> Ref {
        let root = self.root;
        let elems = &self.elems;
        for elem in elems {
            w.obj(elem.at, |out| {
                out.extend_from_slice(b"<</Type/StructElem/S");
                let s = elem
                    .tag
                    .role
                    .as_deref()
                    .unwrap_or_else(|| elem.tag.kind.name());
                name(out, s);
                out.extend_from_slice(b"/P ");
                match elem.parent {
                    Some(p) => elems[p.0 as usize].at.put(out),
                    None => root.put(out),
                }
                if let Some(page) = elem.page {
                    out.extend_from_slice(b"/Pg ");
                    page.put(out);
                }
                out.extend_from_slice(b"/K[");
                for kid in &elem.kids {
                    match *kid {
                        Kid::Elem(id) => elems[id.0 as usize].at.put(out),
                        Kid::Content {
                            page,
                            stream: None,
                            mcid,
                        } if Some(page) == elem.page => {
                            let _ = write!(out, "{mcid}");
                        }
                        Kid::Content { page, stream, mcid } => {
                            out.extend_from_slice(b"<</Type/MCR/Pg ");
                            page.put(out);
                            if let Some(stream) = stream {
                                out.extend_from_slice(b"/Stm ");
                                stream.put(out);
                            }
                            let _ = write!(out, "/MCID {mcid}>>");
                        }
                    }
                    out.push(b' ');
                }
                out.push(b']');
                let fields = [
                    ("T", &elem.tag.title),
                    ("Alt", &elem.tag.alt),
                    ("ActualText", &elem.tag.actual_text),
                    ("Lang", &elem.tag.lang),
                ];
                for (key, value) in fields {
                    if let Some(value) = value {
                        let _ = write!(out, "/{key}");
                        text(out, value);
                    }
                }
                out.extend_from_slice(b">>");
            });
        }
        let parent_tree = w.alloc();
        w.obj(parent_tree, |out| {
            out.extend_from_slice(b"<</Nums[");
            for (key, ids) in self.parents.iter().enumerate() {
                let _ = write!(out, "{key}[");
                for id in ids {
                    elems[id.0 as usize].at.put(out);
                    out.push(b' ');
                }
                out.extend_from_slice(b"] ");
            }
            out.extend_from_slice(b"]>>");
        });
        let mut roles: Vec<(&str, &str)> = elems
            .iter()
            .filter_map(|e| Some((e.tag.role.as_deref()?, e.tag.kind.name())))
            .filter(|(role, kind)| role != kind)
            .collect();
        roles.sort_unstable();
        roles.dedup_by_key(|(role, _)| *role);
        let top = &self.top;
        let next_key = self.parents.len();
        w.obj(root, |out| {
            out.extend_from_slice(b"<</Type/StructTreeRoot/K[");
            for id in top {
                elems[id.0 as usize].at.put(out);
                out.push(b' ');
            }
            out.extend_from_slice(b"]/ParentTree ");
            parent_tree.put(out);
            let _ = write!(out, "/ParentTreeNextKey {next_key}");
            if !roles.is_empty() {
                out.extend_from_slice(b"/RoleMap<<");
                for (role, kind) in roles {
                    name(out, role);
                    name(out, kind);
                }
                out.extend_from_slice(b">>");
            }
            out.extend_from_slice(b">>");
        });
        root
    }
}
