//! A tagged document's logical structure read: its structure tree, each
//! element's kind through the role map, its kids — other elements,
//! marked-content sequences of a page or a form, annotations and other
//! objects — and what it says of itself; the parent tree mapping marked
//! content back to its element; and the document's text in the order its
//! structure reads, cut into blocks. An untagged document reads in each
//! page's content order instead.

use std::collections::{HashMap, HashSet};

use super::document::Document;
use super::syntax::{Dict, Object, text_string};
use super::text::{Glyph, TextLayer};
use super::tree;
use crate::tag::StructType;

/// A marked-content sequence: the form whose stream it is in (`None` for
/// the page's) and its identifier.
type MarkKey = (Option<u32>, u32);

/// The most elements a tree is read to.
const MAX_ELEMENTS: usize = 1 << 20;

/// How deep elements are read.
const MAX_DEPTH: u32 = 256;

/// A document's structure tree.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StructTree {
    /// Every element, each before its kids.
    pub elements: Vec<StructElement>,
    /// The elements at the top of the tree, in order.
    pub roots: Vec<usize>,
    /// The parent tree: by key, the element of each marked-content
    /// identifier of a stream, or of an object.
    parents: HashMap<i64, Vec<Option<usize>>>,
    /// Each page's key into the parent tree.
    page_keys: Vec<Option<i64>>,
    /// Each form's key, by the form's object number.
    stream_keys: HashMap<u32, i64>,
}

/// One element of a [`StructTree`].
#[derive(Debug, Clone, PartialEq)]
pub struct StructElement {
    /// Its kind: a standard type, the role map followed.
    pub kind: StructType,
    /// The type the file gives it, where the role map took it to `kind`.
    pub role: Option<String>,
    pub title: Option<String>,
    /// The description of what it shows.
    pub alt: Option<String>,
    /// The text it reads as, in place of its content's.
    pub actual_text: Option<String>,
    pub lang: Option<String>,
    /// The page its content is on: its own, or its nearest ancestor's.
    pub page: Option<usize>,
    pub parent: Option<usize>,
    /// Its kids in logical order.
    pub kids: Vec<StructKid>,
}

/// A kid of a [`StructElement`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructKid {
    /// Another element, by index.
    Element(usize),
    /// The marked-content sequence `mcid` of page `page`'s content, or of
    /// the form XObject `stream` (its object's number) drawn on it.
    Content {
        page: Option<usize>,
        stream: Option<u32>,
        mcid: u32,
    },
    /// An object, by number: an annotation, a form field.
    Object { page: Option<usize>, object: u32 },
}

impl StructTree {
    /// The element that marked-content sequence `mcid` of page `page`'s
    /// content belongs to, or of the form `stream` on it, by the parent
    /// tree.
    pub fn owner(&self, page: usize, stream: Option<u32>, mcid: u32) -> Option<usize> {
        let key = match stream {
            None => (*self.page_keys.get(page)?)?,
            Some(s) => *self.stream_keys.get(&s)?,
        };
        *self.parents.get(&key)?.get(mcid as usize)?
    }
}

/// The text one marked-content sequence of a page shows.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkedText {
    pub mcid: u32,
    /// The form whose stream it is in, by object number; `None` for the
    /// page's own.
    pub stream: Option<u32>,
    pub text: String,
}

/// One block of a document's text: a paragraph, a heading, a list item, a
/// table cell, a figure's description.
#[derive(Debug, Clone, PartialEq)]
pub struct TextBlock {
    /// The kind of element it is the text of; `P` for text outside any.
    pub kind: StructType,
    /// Its text, its lines joined.
    pub text: String,
    /// The page it starts on.
    pub page: Option<usize>,
    /// A table cell's row and column in its table.
    pub cell: Option<[u32; 2]>,
}

impl Document {
    /// The document's structure tree; `None` for an untagged document.
    pub fn structure(&self) -> Option<StructTree> {
        let catalog = self.catalog()?;
        let root = self.lookup(catalog.as_dict()?, "StructTreeRoot")?;
        let root = root.as_dict()?;
        let roles = match self.lookup(root, "RoleMap") {
            Some(map) => map
                .as_dict()
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.to_owned(), v.as_name()?.to_owned())))
                        .collect()
                })
                .unwrap_or_default(),
            None => HashMap::new(),
        };
        let mut p = Parse {
            doc: self,
            roles,
            pages: self.page_numbers(),
            tree: StructTree::default(),
            seen: HashMap::new(),
            streams: HashSet::new(),
        };
        for kid in p.items(root.get("K")) {
            if let Some(i) = p.element(&kid, None, None, 0) {
                p.tree.roots.push(i);
            }
        }
        if let Some(parents) = root.get("ParentTree") {
            for (key, value) in tree::numbers(self, parents) {
                let owners = match &*self.resolve(&value) {
                    Object::Array(a) => a
                        .iter()
                        .map(|o| o.as_ref().and_then(|r| p.seen.get(&r.num).copied()))
                        .collect(),
                    _ => vec![value.as_ref().and_then(|r| p.seen.get(&r.num).copied())],
                };
                p.tree.parents.insert(key, owners);
            }
        }
        p.tree.page_keys = self
            .pages
            .iter()
            .map(|n| n.dict.as_dict().and_then(|d| d.int("StructParents")))
            .collect();
        for num in std::mem::take(&mut p.streams) {
            let form = self.get(super::syntax::Ref { num, generation: 0 });
            if let Some(key) = form.as_dict().and_then(|d| d.int("StructParents")) {
                p.tree.stream_keys.insert(num, key);
            }
        }
        Some(p.tree)
    }

    /// The text of each marked-content sequence with an identifier on page
    /// `index`, in the order the page first shows each.
    pub fn marked_text(&self, index: usize) -> Vec<MarkedText> {
        self.marked_glyphs(index)
            .into_iter()
            .map(|((stream, mcid), glyphs)| MarkedText {
                mcid,
                stream,
                text: TextLayer::new(glyphs).text,
            })
            .collect()
    }

    /// The glyphs of page `index` by the marked content they are under, in
    /// the order the page first shows each.
    fn marked_glyphs(&self, index: usize) -> Vec<(MarkKey, Vec<Glyph>)> {
        let Some((_, _, glyphs)) = self.run_page(index) else {
            return Vec::new();
        };
        let mut out: Vec<(MarkKey, Vec<Glyph>)> = Vec::new();
        let mut at: HashMap<MarkKey, usize> = HashMap::new();
        for g in glyphs {
            let Some(mark) = g.mark else { continue };
            let i = *at.entry(mark).or_insert_with(|| {
                out.push((mark, Vec::new()));
                out.len() - 1
            });
            out[i].1.push(g);
        }
        out
    }

    /// The document's text in reading order, cut into blocks: its
    /// structure's order, each element's actual text in place of its
    /// content's and a figure's description in place of what it draws; an
    /// untagged document's in each page's content order, cut into
    /// paragraphs where its lines part.
    pub fn text_blocks(&self) -> Vec<TextBlock> {
        if let Some(tree) = self.structure() {
            let mut x = Extract {
                doc: self,
                tree: &tree,
                pages: HashMap::new(),
                blocks: Vec::new(),
                open: None,
                tables: Vec::new(),
            };
            for &root in &tree.roots {
                x.element(root, 0);
            }
            x.close();
            if !x.blocks.is_empty() {
                return x.blocks;
            }
        }
        self.page_blocks()
    }

    /// The document's text in reading order: its [blocks](Self::text_blocks)
    /// a line each, the cells of a table's row on one line apart by tabs.
    pub fn text(&self) -> String {
        let blocks = self.text_blocks();
        let mut out = String::new();
        let mut prev: Option<&TextBlock> = None;
        for b in &blocks {
            if let Some(p) = prev {
                let same_row =
                    matches!((p.cell, b.cell), (Some(a), Some(c)) if a[0] == c[0] && c[1] > 0);
                out.push(if same_row { '\t' } else { '\n' });
            }
            out.push_str(&b.text);
            prev = Some(b);
        }
        out
    }

    /// The text of every page in its content order, a block a paragraph.
    fn page_blocks(&self) -> Vec<TextBlock> {
        let mut blocks = Vec::new();
        for index in 0..self.page_count() {
            let Some(page) = self.page(index) else {
                continue;
            };
            let layer = &page.text;
            let mut prev: Option<viso::render::Rect> = None;
            for line in &layer.lines {
                let text = layer
                    .slice(line.chars.start as usize, line.chars.end as usize)
                    .trim();
                let b = line.bounds;
                let apart = prev.is_none_or(|p| {
                    let gap = b.y - (p.y + p.h);
                    gap > 0.5 * p.h.max(b.h) || b.y + b.h < p.y
                });
                prev = Some(b);
                if text.is_empty() {
                    continue;
                }
                match blocks.last_mut() {
                    Some(TextBlock { text: t, .. }) if !apart => {
                        t.push(' ');
                        t.push_str(text);
                    }
                    _ => blocks.push(TextBlock {
                        kind: StructType::P,
                        text: text.to_owned(),
                        page: Some(index),
                        cell: None,
                    }),
                }
            }
        }
        blocks
    }
}

/// A structure tree being read.
struct Parse<'a> {
    doc: &'a Document,
    roles: HashMap<String, String>,
    pages: HashMap<u32, usize>,
    tree: StructTree,
    /// Each element read, by object number.
    seen: HashMap<u32, usize>,
    /// The forms marked content is in.
    streams: HashSet<u32>,
}

impl Parse<'_> {
    /// The items of a `K` entry: an array's, or the one it is.
    fn items(&self, k: Option<&Object>) -> Vec<Object> {
        let Some(k) = k else { return Vec::new() };
        match k {
            Object::Array(a) => a.clone(),
            Object::Ref(_) => match &*self.doc.resolve(k) {
                Object::Array(a) => a.clone(),
                _ => vec![k.clone()],
            },
            other => vec![other.clone()],
        }
    }

    fn page(&self, pg: Option<&Object>) -> Option<usize> {
        self.pages.get(&pg?.as_ref()?.num).copied()
    }

    /// The standard type `s` names, following the role map, and the name
    /// as given where the map took it there.
    fn kind(&self, s: &str) -> (StructType, Option<String>) {
        if let Some(t) = StructType::standard(s) {
            return (t, None);
        }
        let mut at = s;
        for _ in 0..16 {
            let Some(next) = self.roles.get(at) else {
                break;
            };
            if let Some(t) = StructType::standard(next) {
                return (t, Some(s.to_owned()));
            }
            at = next;
        }
        (StructType::Other(s.to_owned()), None)
    }

    /// Reads the element `o` under `parent`, its content on `page` unless
    /// it says otherwise; its index.
    fn element(
        &mut self,
        o: &Object,
        parent: Option<usize>,
        page: Option<usize>,
        depth: u32,
    ) -> Option<usize> {
        if depth > MAX_DEPTH || self.tree.elements.len() >= MAX_ELEMENTS {
            return None;
        }
        let num = o.as_ref().map(|r| r.num);
        if num.is_some_and(|n| self.seen.contains_key(&n)) {
            return None;
        }
        let doc = self.doc;
        let v = doc.resolve(o);
        let d = v.as_dict()?;
        let s = doc.lookup(d, "S")?;
        let (kind, role) = self.kind(s.as_name()?);
        let index = self.tree.elements.len();
        if let Some(n) = num {
            self.seen.insert(n, index);
        }
        let page = self.page(d.get("Pg")).or(page);
        let string = |key: &str| -> Option<String> {
            doc.lookup(d, key).and_then(|t| t.as_str().map(text_string))
        };
        self.tree.elements.push(StructElement {
            kind,
            role,
            title: string("T"),
            alt: string("Alt"),
            actual_text: string("ActualText"),
            lang: string("Lang"),
            page,
            parent,
            kids: Vec::new(),
        });
        let mut kids = Vec::new();
        for item in self.items(d.get("K")) {
            if let Some(kid) = self.kid(&item, index, page, depth) {
                kids.push(kid);
            }
        }
        self.tree.elements[index].kids = kids;
        Some(index)
    }

    /// One kid of element `index`.
    fn kid(
        &mut self,
        item: &Object,
        index: usize,
        page: Option<usize>,
        depth: u32,
    ) -> Option<StructKid> {
        if let Object::Int(mcid) = item {
            return Some(StructKid::Content {
                page,
                stream: None,
                mcid: u32::try_from(*mcid).ok()?,
            });
        }
        let doc = self.doc;
        let v = doc.resolve(item);
        let d: &Dict = v.as_dict()?;
        match d.name("Type") {
            Some("MCR") => {
                let stream = d.get("Stm").and_then(Object::as_ref).map(|r| r.num);
                if let Some(s) = stream {
                    self.streams.insert(s);
                }
                Some(StructKid::Content {
                    page: self.page(d.get("Pg")).or(page),
                    stream,
                    mcid: u32::try_from(doc.lookup(d, "MCID")?.as_i64()?).ok()?,
                })
            }
            Some("OBJR") => Some(StructKid::Object {
                page: self.page(d.get("Pg")).or(page),
                object: d.get("Obj")?.as_ref()?.num,
            }),
            _ => self
                .element(item, Some(index), page, depth + 1)
                .map(StructKid::Element),
        }
    }
}

/// How an element's text is cut into blocks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    /// It holds blocks: its text, where it has its own, is a block apart.
    Group,
    /// Its text is a block, holding what is nested in it.
    Block,
    /// Its text runs on in the block it is in.
    Inline,
    /// It is no content.
    Artifact,
}

fn class(kind: &StructType) -> Class {
    use StructType as S;
    match kind {
        S::Document
        | S::DocumentFragment
        | S::Part
        | S::Art
        | S::Sect
        | S::Div
        | S::Aside
        | S::BlockQuote
        | S::Toc
        | S::Index
        | S::NonStruct
        | S::Private
        | S::L
        | S::Table
        | S::Tr
        | S::THead
        | S::TBody
        | S::TFoot => Class::Group,
        S::P
        | S::H
        | S::H1
        | S::H2
        | S::H3
        | S::H4
        | S::H5
        | S::H6
        | S::Li
        | S::Th
        | S::Td
        | S::Caption
        | S::Toci
        | S::Title
        | S::Figure
        | S::Formula
        | S::Form
        | S::Note
        | S::FeNote
        | S::BibEntry => Class::Block,
        S::Artifact => Class::Artifact,
        _ => Class::Inline,
    }
}

/// A block being read.
struct Open {
    kind: StructType,
    page: Option<usize>,
    cell: Option<[u32; 2]>,
    text: String,
    /// The glyphs read since the last literal text, and their page.
    run: Vec<Glyph>,
    run_page: Option<usize>,
}

/// The document's text being read along its structure.
struct Extract<'a> {
    doc: &'a Document,
    tree: &'a StructTree,
    /// Each page's glyphs by marked content, once read.
    pages: HashMap<usize, HashMap<MarkKey, Vec<Glyph>>>,
    blocks: Vec<TextBlock>,
    open: Option<Open>,
    /// The tables open: the row and the column read up to.
    tables: Vec<[i64; 2]>,
}

impl Extract<'_> {
    fn element(&mut self, e: usize, depth: u32) {
        if depth > MAX_DEPTH {
            return;
        }
        let tree = self.tree;
        let el = &tree.elements[e];
        let class = class(&el.kind);
        let mut began = false;
        match class {
            Class::Artifact => return,
            Class::Group => {
                self.close();
                match el.kind {
                    StructType::Table => self.tables.push([-1, 0]),
                    StructType::Tr => {
                        if let Some(t) = self.tables.last_mut() {
                            *t = [t[0] + 1, 0];
                        }
                    }
                    _ => {}
                }
            }
            Class::Block if self.open.is_none() => {
                let cell = match el.kind {
                    StructType::Td | StructType::Th => self.tables.last_mut().map(|t| {
                        let cell = [t[0].max(0) as u32, t[1] as u32];
                        t[1] += 1;
                        cell
                    }),
                    _ => None,
                };
                self.open = Some(Open {
                    kind: el.kind.clone(),
                    page: el.page,
                    cell,
                    text: String::new(),
                    run: Vec::new(),
                    run_page: None,
                });
                began = true;
            }
            // A block inside a block runs on in it, apart.
            Class::Block => self.flush_run(),
            Class::Inline => {}
        }
        if let Some(text) = replacement(tree, e) {
            self.literal(text, el.page);
        } else {
            for kid in &el.kids {
                match *kid {
                    StructKid::Element(k) => self.element(k, depth + 1),
                    StructKid::Content { page, stream, mcid } => {
                        if let Some(page) = page.or(el.page) {
                            self.content(page, stream, mcid);
                        }
                    }
                    StructKid::Object { .. } => {}
                }
            }
        }
        match class {
            Class::Block if began => self.close(),
            Class::Block => self.flush_run(),
            Class::Group => {
                self.close();
                if el.kind == StructType::Table {
                    self.tables.pop();
                }
            }
            _ => {}
        }
    }

    /// The block open, a paragraph opened on `page` where none is.
    fn ensure(&mut self, page: Option<usize>) -> &mut Open {
        self.open.get_or_insert_with(|| Open {
            kind: StructType::P,
            page,
            cell: None,
            text: String::new(),
            run: Vec::new(),
            run_page: None,
        })
    }

    /// Adds the glyphs of marked content `mcid` of page `page`.
    fn content(&mut self, page: usize, stream: Option<u32>, mcid: u32) {
        let doc = self.doc;
        let glyphs = self
            .pages
            .entry(page)
            .or_insert_with(|| doc.marked_glyphs(page).into_iter().collect())
            .remove(&(stream, mcid));
        let Some(glyphs) = glyphs else { return };
        if self.ensure(Some(page)).run_page.is_some_and(|p| p != page) {
            self.flush_run();
        }
        let open = self.ensure(Some(page));
        open.page.get_or_insert(page);
        open.run_page = Some(page);
        open.run.extend(glyphs);
    }

    /// Adds `text` as it is.
    fn literal(&mut self, text: &str, page: Option<usize>) {
        self.ensure(page);
        self.flush_run();
        if let Some(open) = &mut self.open {
            open.page = open.page.or(page);
            join(&mut open.text, text);
        }
    }

    /// Turns the glyphs read so far into text, spaced and broken where
    /// they stand apart.
    fn flush_run(&mut self) {
        let Some(open) = &mut self.open else { return };
        if open.run.is_empty() {
            return;
        }
        let text = TextLayer::new(std::mem::take(&mut open.run)).text;
        join(&mut open.text, &text);
        open.run_page = None;
    }

    /// Closes the block open.
    fn close(&mut self) {
        self.flush_run();
        let Some(open) = self.open.take() else { return };
        let text = open.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            self.blocks.push(TextBlock {
                kind: open.kind,
                text,
                page: open.page,
                cell: open.cell,
            });
        }
    }
}

/// `text` appended to `out`, a space between where neither has one.
fn join(out: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !out.is_empty()
        && !out.ends_with(char::is_whitespace)
        && !text.starts_with(char::is_whitespace)
    {
        out.push(' ');
    }
    out.push_str(text);
}

/// The text element `e` reads as in place of its content: its actual text,
/// or its description where it is a figure, a formula, a form field, or
/// holds no content.
fn replacement(tree: &StructTree, e: usize) -> Option<&str> {
    let el = &tree.elements[e];
    if let Some(t) = &el.actual_text {
        return Some(t);
    }
    let alt = el.alt.as_deref()?;
    let pictured = matches!(
        el.kind,
        StructType::Figure | StructType::Formula | StructType::Form
    );
    (pictured || !has_content(tree, e, 0)).then_some(alt)
}

fn has_content(tree: &StructTree, e: usize, depth: u32) -> bool {
    depth < MAX_DEPTH
        && tree.elements[e].kids.iter().any(|k| match *k {
            StructKid::Element(c) => has_content(tree, c, depth + 1),
            StructKid::Content { .. } => true,
            StructKid::Object { .. } => false,
        })
}
