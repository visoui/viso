//! A small, strict-enough XML parser for SVG documents.
//!
//! Produces a flat node arena ([`XmlDoc`]) with namespace-resolved element and
//! attribute names. Supports elements, attributes (both quote styles), text,
//! CDATA, comments, processing instructions, the predefined and numeric
//! character references, and internal-subset `<!ENTITY name "value">`
//! declarations (Illustrator exports rely on them for `xmlns="&ns_svg;"`).
//! External entities and DTD validation are intentionally not supported.

use std::borrow::Cow;
use std::collections::HashMap;

pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub(crate) const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
pub(crate) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// Index of a node in [`XmlDoc::nodes`].
pub(crate) type NodeId = usize;

/// A range of the document's string buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    start: u32,
    end: u32,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum XmlKind {
    /// An element. `name` is the local name; `svg` is set when it lives in the
    /// SVG namespace (or no namespace at all — lenient, like browsers opening a
    /// bare `<svg>` file without `xmlns`). `attrs` is its range of the
    /// document's attributes.
    Element {
        name: Span,
        svg: bool,
        attrs: (u32, u32),
    },
    Text(Span),
}

#[derive(Debug, Clone)]
pub(crate) struct XmlNode {
    pub kind: XmlKind,
    pub parent: Option<NodeId>,
    first_child: Option<NodeId>,
    last_child: Option<NodeId>,
    next_sibling: Option<NodeId>,
}

/// A parsed document: its nodes in document order, their names, values and
/// text as ranges of one string buffer (the source, then what entity
/// expansion and name resolution wrote), so a node allocates nothing of its
/// own.
#[derive(Debug, Clone)]
pub(crate) struct XmlDoc {
    pub nodes: Vec<XmlNode>,
    pub root: NodeId,
    text: String,
    /// Every element's attributes, `(name, value)`, an element's together.
    attrs: Vec<(Span, Span)>,
}

/// A parse failure with the byte offset where it was detected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlError {
    pub pos: usize,
    pub msg: &'static str,
}

impl std::fmt::Display for XmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.msg, self.pos)
    }
}

impl XmlDoc {
    /// The text `span` covers.
    pub(crate) fn str(&self, span: Span) -> &str {
        let range = span.start as usize..span.end as usize;
        debug_assert!(
            self.text.is_char_boundary(range.start) && self.text.is_char_boundary(range.end)
        );
        // SAFETY: every span is made by `span` or `write` over a whole
        // `&str` lying in, or written to, the buffer, which is never cut:
        // both ends are in bounds and on character boundaries.
        unsafe { self.text.get_unchecked(range) }
    }

    /// The bytes `span` covers, for comparing without making a `str`.
    fn bytes(&self, span: Span) -> &[u8] {
        &self.text.as_bytes()[span.start as usize..span.end as usize]
    }

    pub(crate) fn element_name(&self, id: NodeId) -> Option<&str> {
        match self.nodes[id].kind {
            XmlKind::Element {
                name, svg: true, ..
            } => Some(self.str(name)),
            _ => None,
        }
    }

    /// The text of text node `id`.
    pub(crate) fn text(&self, id: NodeId) -> Option<&str> {
        match self.nodes[id].kind {
            XmlKind::Text(span) => Some(self.str(span)),
            XmlKind::Element { .. } => None,
        }
    }

    /// Element `id`'s attributes as ranges of the buffer, `(name, value)`.
    pub(crate) fn attr_spans(&self, id: NodeId) -> &[(Span, Span)] {
        match self.nodes[id].kind {
            XmlKind::Element { attrs, .. } => &self.attrs[attrs.0 as usize..attrs.1 as usize],
            XmlKind::Text(_) => &[],
        }
    }

    pub(crate) fn attr(&self, id: NodeId, name: &str) -> Option<&str> {
        let name = name.as_bytes();
        self.attr_spans(id)
            .iter()
            .find(|&&(k, _)| self.bytes(k) == name)
            .map(|&(_, v)| self.str(v))
    }

    /// Every child of `id`, text included, in document order.
    pub(crate) fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.nodes[id].first_child, |&c| self.nodes[c].next_sibling)
    }

    /// Element children in document order (text nodes skipped).
    pub(crate) fn element_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(id)
            .filter(|&c| matches!(self.nodes[c].kind, XmlKind::Element { .. }))
    }

    /// Concatenated text content of all descendant text nodes.
    pub(crate) fn text_content(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(id, &mut out);
        out
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        for c in self.children(id) {
            match self.nodes[c].kind {
                XmlKind::Text(t) => out.push_str(self.str(t)),
                XmlKind::Element { .. } => self.collect_text(c, out),
            }
        }
    }

    /// The span of `s`: where it lies in the source when it is a piece of
    /// it, else written to the end of the buffer.
    fn span(&mut self, s: &str, source: &str) -> Span {
        let base = source.as_ptr() as usize;
        let at = s.as_ptr() as usize;
        if at >= base && at + s.len() <= base + source.len() {
            let start = (at - base) as u32;
            return Span {
                start,
                end: start + s.len() as u32,
            };
        }
        self.write(&[s])
    }

    /// `parts` written one after another to the end of the buffer.
    fn write(&mut self, parts: &[&str]) -> Span {
        let start = self.text.len() as u32;
        for part in parts {
            self.text.push_str(part);
        }
        Span {
            start,
            end: self.text.len() as u32,
        }
    }

    /// Adds `node` as the last child of `parent`, or as the root.
    fn push(&mut self, node: XmlKind, parent: Option<NodeId>) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(XmlNode {
            kind: node,
            parent,
            first_child: None,
            last_child: None,
            next_sibling: None,
        });
        if let Some(p) = parent {
            match self.nodes[p].last_child {
                Some(last) => self.nodes[last].next_sibling = Some(id),
                None => self.nodes[p].first_child = Some(id),
            }
            self.nodes[p].last_child = Some(id);
        }
        id
    }

    /// Adds `text` under `parent`, joined to a text node it already ends
    /// with (text and CDATA side by side).
    fn push_text(&mut self, parent: NodeId, text: &str, source: &str) {
        if let Some(last) = self.nodes[parent].last_child
            && let XmlKind::Text(held) = self.nodes[last].kind
        {
            let before = self.str(held).to_owned();
            let joined = self.write(&[&before, text]);
            self.nodes[last].kind = XmlKind::Text(joined);
            return;
        }
        let span = self.span(text, source);
        self.push(XmlKind::Text(span), Some(parent));
    }
}

/// An attribute as written: its qualified name and its value, borrowed from
/// the source unless a reference or whitespace had it rewritten.
type RawAttr<'a> = (&'a str, Cow<'a, str>);

struct Parser<'a> {
    text: &'a str,
    s: &'a [u8],
    pos: usize,
    entities: HashMap<String, String>,
    /// The attributes of the start tag being read.
    raw: Vec<RawAttr<'a>>,
}

/// Maximum nesting depth; deeper documents are rejected rather than risking
/// stack exhaustion further down the pipeline.
const MAX_DEPTH: usize = 1024;

/// (node id, qname, how many namespace declarations were in scope before
/// it) of an element still open while parsing.
type OpenElement<'a> = (NodeId, &'a str, usize);

/// Parse an XML document.
pub(crate) fn parse(text: &str) -> Result<XmlDoc, XmlError> {
    let mut p = Parser {
        text,
        s: text.as_bytes(),
        pos: 0,
        entities: HashMap::new(),
        raw: Vec::new(),
    };
    if p.s.starts_with(b"\xEF\xBB\xBF") {
        p.pos = 3;
    }

    let mut doc = XmlDoc {
        // About one node per 40 bytes of an SVG.
        nodes: Vec::with_capacity(text.len() / 40 + 4),
        root: 0,
        text: text.to_owned(),
        attrs: Vec::with_capacity(text.len() / 24 + 4),
    };
    let mut stack: Vec<OpenElement> = Vec::new();
    // The namespace declarations in scope, innermost last.
    let mut scope: Vec<(&str, String)> = Vec::new();
    let mut root: Option<NodeId> = None;

    loop {
        if p.pos >= p.s.len() {
            break;
        }
        if p.s[p.pos] == b'<' {
            if p.starts_with("<!--") {
                p.skip_until("-->")?;
            } else if p.starts_with("<?") {
                p.skip_until("?>")?;
            } else if p.starts_with("<![CDATA[") {
                p.pos += 9;
                let start = p.pos;
                let end = p.find("]]>").ok_or(p.err("unterminated CDATA"))?;
                p.pos = end + 3;
                if let Some((parent, _, _)) = stack.last() {
                    // The markup around it is ASCII, so this is on character
                    // boundaries.
                    doc.push_text(*parent, &text[start..end], text);
                }
            } else if p.starts_with("<!DOCTYPE") {
                p.parse_doctype()?;
            } else if p.starts_with("</") {
                p.pos += 2;
                let name = p.parse_name()?;
                p.skip_ws();
                p.expect(b'>')?;
                match stack.pop() {
                    Some((_, open, outer)) if open == name => scope.truncate(outer),
                    _ => return Err(p.err("mismatched closing tag")),
                }
                if stack.is_empty() {
                    // Only trailing misc (comments/PIs/whitespace) may follow.
                    p.skip_trailing()?;
                    break;
                }
            } else {
                p.pos += 1;
                let (qname, self_closing) = p.parse_tag()?;
                if stack.is_empty() && root.is_some() {
                    return Err(p.err("multiple root elements"));
                }
                if stack.len() >= MAX_DEPTH {
                    return Err(p.err("document nested too deeply"));
                }
                // Namespace scope: the parent's, then this tag's
                // `xmlns`/`xmlns:*` declarations.
                let outer = scope.len();
                for (k, v) in &p.raw {
                    if *k == "xmlns" {
                        scope.push(("", v.to_string()));
                    } else if let Some(prefix) = k.strip_prefix("xmlns:") {
                        scope.push((prefix, v.to_string()));
                    }
                }
                let element = resolve_element(&mut doc, qname, &p.raw, &scope, text);
                let parent = stack.last().map(|s| s.0);
                let id = doc.push(element, parent);
                if parent.is_none() {
                    root = Some(id);
                }
                if self_closing {
                    scope.truncate(outer);
                    if stack.is_empty() {
                        p.skip_trailing()?;
                        break;
                    }
                } else {
                    stack.push((id, qname, outer));
                }
            }
        } else {
            let start = p.pos;
            let mut blank = true;
            while p.pos < p.s.len() && p.s[p.pos] != b'<' {
                blank &= matches!(p.s[p.pos], b' ' | b'\t' | b'\n' | b'\r');
                p.pos += 1;
            }
            let raw = &text[start..p.pos];
            match stack.last() {
                // Whitespace between elements counts only where text is
                // content.
                Some(&(_, qname, _)) if blank && !holds_text(split_qname(qname).1) => {}
                Some((parent, _, _)) => {
                    let decoded = p.decode_entities(raw, start)?;
                    doc.push_text(*parent, &decoded, text);
                }
                None if raw.trim().is_empty() => {}
                None => {
                    return Err(XmlError {
                        pos: start,
                        msg: "text outside the root element",
                    });
                }
            }
        }
    }

    if !stack.is_empty() {
        return Err(p.err("unclosed element"));
    }
    doc.root = root.ok_or(p.err("no root element"))?;
    Ok(doc)
}

/// Whether text in element `local` is content of it: in text and its
/// pieces, and in the elements whose content is a text of their own.
fn holds_text(local: &str) -> bool {
    matches!(
        local,
        "text"
            | "tspan"
            | "textPath"
            | "a"
            | "tref"
            | "altGlyph"
            | "style"
            | "script"
            | "title"
            | "desc"
    )
}

fn lookup_ns<'a>(scope: &'a [(&str, String)], prefix: &str) -> Option<&'a str> {
    scope
        .iter()
        .rev()
        .find(|(p, _)| *p == prefix)
        .map(|(_, u)| u.as_str())
}

/// Resolve a raw tag's element and attribute names against the namespace
/// scope, its attributes added to `doc`'s.
///
/// Attributes keep their local name when unprefixed; `xlink:*` becomes
/// `xlink:<local>` (normalized to `href` for `xlink:href`), `xml:space` stays
/// `xml:space`, and attributes in any foreign namespace are dropped (Inkscape's
/// `inkscape:*`, `sodipodi:*` and friends never affect rendering).
fn resolve_element(
    doc: &mut XmlDoc,
    qname: &str,
    raw: &[RawAttr<'_>],
    scope: &[(&str, String)],
    source: &str,
) -> XmlKind {
    let (prefix, local) = split_qname(qname);
    let ns = lookup_ns(scope, prefix);
    let svg = match ns {
        Some(uri) => uri == SVG_NS,
        None => prefix.is_empty(),
    };

    let first = doc.attrs.len();
    for (k, v) in raw {
        if *k == "xmlns" || k.starts_with("xmlns:") {
            continue;
        }
        let (ap, al) = split_qname(k);
        let name = if ap.is_empty() {
            doc.span(al, source)
        } else {
            match lookup_ns(scope, ap) {
                Some(XLINK_NS) => {
                    if al == "href" {
                        // SVG 2 `href` wins over `xlink:href` when both exist.
                        if doc.attrs[first..]
                            .iter()
                            .any(|&(n, _)| doc.str(n) == "href")
                        {
                            continue;
                        }
                        // The `href` of `xlink:href`, as written.
                        doc.span(al, source)
                    } else {
                        doc.write(&["xlink:", al])
                    }
                }
                Some(XML_NS) => doc.write(&["xml:", al]),
                None if ap == "xml" => doc.write(&["xml:", al]),
                _ => continue,
            }
        };
        let value = doc.span(v, source);
        if doc.str(name) == "href"
            && let Some(at) = doc.attrs[first..]
                .iter()
                .position(|&(n, _)| doc.str(n) == "href")
        {
            doc.attrs[first + at].1 = value;
            continue;
        }
        doc.attrs.push((name, value));
    }
    XmlKind::Element {
        name: doc.span(local, source),
        svg,
        attrs: (first as u32, doc.attrs.len() as u32),
    }
}

fn split_qname(q: &str) -> (&str, &str) {
    match q.find(':') {
        Some(i) => (&q[..i], &q[i + 1..]),
        None => ("", q),
    }
}

impl<'a> Parser<'a> {
    fn err(&self, msg: &'static str) -> XmlError {
        XmlError { pos: self.pos, msg }
    }

    fn starts_with(&self, lit: &str) -> bool {
        self.s[self.pos..].starts_with(lit.as_bytes())
    }

    fn find(&self, lit: &str) -> Option<usize> {
        let needle = lit.as_bytes();
        self.s[self.pos..]
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|i| self.pos + i)
    }

    fn skip_until(&mut self, lit: &str) -> Result<(), XmlError> {
        let end = self.find(lit).ok_or(self.err("unterminated markup"))?;
        self.pos = end + lit.len();
        Ok(())
    }

    /// Skips the literal whose opening quote is at `pos`, past its closing
    /// quote. Returns the span between the quotes.
    fn quoted(&mut self) -> Result<(usize, usize), XmlError> {
        let quote = self.s[self.pos];
        let start = self.pos + 1;
        let len = self.s[start..]
            .iter()
            .position(|&b| b == quote)
            .ok_or(self.err("unterminated literal"))?;
        self.pos = start + len + 1;
        Ok((start, start + len))
    }

    fn skip_ws(&mut self) {
        while self.pos < self.s.len() && matches!(self.s[self.pos], b' ' | b'\t' | b'\n' | b'\r') {
            self.pos += 1;
        }
    }

    fn expect(&mut self, b: u8) -> Result<(), XmlError> {
        if self.s.get(self.pos) == Some(&b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.err("unexpected character"))
        }
    }

    /// After the root element closes: allow whitespace, comments and PIs only.
    fn skip_trailing(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_ws();
            if self.pos >= self.s.len() {
                return Ok(());
            }
            if self.starts_with("<!--") {
                self.skip_until("-->")?;
            } else if self.starts_with("<?") {
                self.skip_until("?>")?;
            } else {
                // Browsers reject trailing content; being lenient here costs
                // nothing and keeps concatenated/garbage-tailed files usable.
                self.pos = self.s.len();
                return Ok(());
            }
        }
    }

    fn parse_name(&mut self) -> Result<&'a str, XmlError> {
        let start = self.pos;
        while self.pos < self.s.len() {
            let c = self.s[self.pos];
            let ok =
                c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'-' | b'.') || c >= 0x80;
            if !ok {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            return Err(self.err("expected a name"));
        }
        // A name ends before an ASCII byte, so on a character boundary.
        Ok(&self.text[start..self.pos])
    }

    /// Parse a start tag after the `<`, its attributes left in `raw`.
    /// Returns the tag's qualified name and whether it was self-closing.
    fn parse_tag(&mut self) -> Result<(&'a str, bool), XmlError> {
        let qname = self.parse_name()?;
        self.raw.clear();
        loop {
            self.skip_ws();
            match self.s.get(self.pos) {
                Some(b'>') => {
                    self.pos += 1;
                    return Ok((qname, false));
                }
                Some(b'/') => {
                    self.pos += 1;
                    self.expect(b'>')?;
                    return Ok((qname, true));
                }
                Some(_) => {
                    let name = self.parse_name()?;
                    self.skip_ws();
                    self.expect(b'=')?;
                    self.skip_ws();
                    let quote = match self.s.get(self.pos) {
                        Some(&q @ (b'"' | b'\'')) => q,
                        _ => return Err(self.err("expected a quoted attribute value")),
                    };
                    self.pos += 1;
                    let start = self.pos;
                    // Whether the value holds a reference or whitespace
                    // other than spaces, so needs more than a copy.
                    let mut special = false;
                    while self.pos < self.s.len() && self.s[self.pos] != quote {
                        special |= matches!(self.s[self.pos], b'&' | b'\t' | b'\n' | b'\r');
                        self.pos += 1;
                    }
                    if self.pos >= self.s.len() {
                        return Err(self.err("unterminated attribute value"));
                    }
                    let raw = &self.text[start..self.pos];
                    self.pos += 1;
                    if self.raw.iter().any(|&(k, _)| k == name) {
                        continue;
                    }
                    let value = if special {
                        // Attribute-value normalization: literal whitespace
                        // becomes a space.
                        Cow::Owned(
                            self.decode_entities(raw, start)?
                                .replace(['\t', '\n', '\r'], " "),
                        )
                    } else {
                        Cow::Borrowed(raw)
                    };
                    self.raw.push((name, value));
                }
                None => return Err(self.err("unterminated start tag")),
            }
        }
    }

    /// `<!DOCTYPE ... [ internal subset ]>` — records `<!ENTITY>` declarations,
    /// skips everything else.
    fn parse_doctype(&mut self) -> Result<(), XmlError> {
        self.pos += "<!DOCTYPE".len();
        while self.pos < self.s.len() {
            match self.s[self.pos] {
                b'>' => {
                    self.pos += 1;
                    return Ok(());
                }
                b'[' => {
                    self.pos += 1;
                    self.parse_internal_subset()?;
                }
                b'"' | b'\'' => {
                    self.quoted()?;
                }
                _ => self.pos += 1,
            }
        }
        Err(self.err("unterminated DOCTYPE"))
    }

    fn parse_internal_subset(&mut self) -> Result<(), XmlError> {
        loop {
            self.skip_ws();
            if self.pos >= self.s.len() {
                return Err(self.err("unterminated DOCTYPE internal subset"));
            }
            if self.s[self.pos] == b']' {
                self.pos += 1;
                return Ok(());
            }
            if self.starts_with("<!--") {
                self.skip_until("-->")?;
            } else if self.starts_with("<!ENTITY") {
                self.pos += "<!ENTITY".len();
                self.skip_ws();
                let parameter = self.s.get(self.pos) == Some(&b'%');
                if parameter {
                    self.pos += 1;
                    self.skip_ws();
                }
                let name = self.parse_name()?;
                self.skip_ws();
                let value = match self.s.get(self.pos) {
                    Some(b'"' | b'\'') => {
                        let (start, end) = self.quoted()?;
                        Some(String::from_utf8_lossy(&self.s[start..end]).into_owned())
                    }
                    // External (SYSTEM/PUBLIC) entities are not fetched.
                    _ => None,
                };
                self.skip_until(">")?;
                if let Some(v) = value
                    && !parameter
                {
                    self.entities.entry(name.to_string()).or_insert(v);
                }
            } else if self.starts_with("<!") || self.starts_with("<?") {
                // ELEMENT / ATTLIST / NOTATION / PI declarations: skip, honoring
                // quoted strings that may contain '>'.
                self.pos += 2;
                loop {
                    match self.s.get(self.pos) {
                        Some(b'>') => break,
                        Some(b'"' | b'\'') => {
                            self.quoted()?;
                        }
                        Some(_) => self.pos += 1,
                        None => return Err(self.err("unterminated declaration")),
                    }
                }
                self.pos += 1;
            } else {
                // Parameter-entity references (`%name;`) and stray bytes.
                self.pos += 1;
            }
        }
    }

    /// Expand character and entity references in `raw` (which started at byte
    /// `at`, for error positions). Custom entities may reference others; the
    /// expansion depth is bounded to defeat "billion laughs" documents.
    fn decode_entities<'r>(&self, raw: &'r str, at: usize) -> Result<Cow<'r, str>, XmlError> {
        if !raw.contains('&') {
            return Ok(raw.into());
        }
        let mut out = String::with_capacity(raw.len());
        self.expand_into(raw, at, &mut out, 0)?;
        Ok(out.into())
    }

    fn expand_into(
        &self,
        raw: &str,
        at: usize,
        out: &mut String,
        depth: u32,
    ) -> Result<(), XmlError> {
        const MAX_EXPANDED: usize = 8 << 20;
        let mut rest = raw;
        while let Some(i) = rest.find('&') {
            out.push_str(&rest[..i]);
            rest = &rest[i + 1..];
            let Some(end) = rest.find(';') else {
                // A bare '&' — not well-formed, but keep it literally.
                out.push('&');
                continue;
            };
            let name = &rest[..end];
            rest = &rest[end + 1..];
            match name {
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "amp" => out.push('&'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if name.starts_with("#x") || name.starts_with("#X") => {
                    let c = u32::from_str_radix(&name[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or(XmlError {
                            pos: at,
                            msg: "invalid character reference",
                        })?;
                    out.push(c);
                }
                _ if name.starts_with('#') => {
                    let c = name[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or(XmlError {
                            pos: at,
                            msg: "invalid character reference",
                        })?;
                    out.push(c);
                }
                _ => match self.entities.get(name) {
                    Some(v) if depth < 8 => self.expand_into(v, at, out, depth + 1)?,
                    Some(_) => {
                        return Err(XmlError {
                            pos: at,
                            msg: "entity expansion too deep",
                        });
                    }
                    None => {
                        out.push('&');
                        out.push_str(name);
                        out.push(';');
                    }
                },
            }
            if out.len() > MAX_EXPANDED {
                return Err(XmlError {
                    pos: at,
                    msg: "entity expansion too large",
                });
            }
        }
        out.push_str(rest);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_namespaces_entities_and_cdata() {
        let src = r##"<?xml version="1.0"?>
<!DOCTYPE svg [ <!ENTITY ns_svg "http://www.w3.org/2000/svg"> ]>
<!-- c -->
<svg xmlns="&ns_svg;" xmlns:x="http://www.w3.org/1999/xlink" xmlns:ink="urn:ink">
  <use x:href="#a" ink:label="z" title="a &amp; b &#x41;"/>
  <style><![CDATA[ rect { fill: red } ]]></style>
  <ink:thing/>
</svg>"##;
        let doc = parse(src).unwrap();
        assert_eq!(doc.element_name(doc.root), Some("svg"));
        let kids: Vec<_> = doc.element_children(doc.root).collect();
        assert_eq!(kids.len(), 3);
        assert_eq!(doc.attr(kids[0], "href"), Some("#a"));
        assert_eq!(doc.attr(kids[0], "label"), None);
        assert_eq!(doc.attr(kids[0], "title"), Some("a & b A"));
        assert!(doc.text_content(kids[1]).contains("fill: red"));
        assert_eq!(doc.element_name(kids[2]), None, "foreign element");
    }

    #[test]
    fn rejects_mismatched_tags() {
        assert!(parse("<svg><g></svg>").is_err());
        assert!(parse("not xml").is_err());
    }

    #[test]
    fn rejects_a_doctype_literal_left_open() {
        for src in [
            "<!DOCTYPE svg [<!ENTITY g \"never closed",
            "<!DOCTYPE svg [<!ENTITY g 'never closed>]><svg/>",
            "<!DOCTYPE svg [<!ATTLIST svg a CDATA \"never closed",
            "<!DOCTYPE svg [<!ELEMENT svg ANY",
            "<!DOCTYPE svg PUBLIC \"never closed",
        ] {
            assert!(parse(src).is_err(), "{src}");
        }
        let doc = parse("<!DOCTYPE svg [<!ATTLIST svg a CDATA \">\">]><svg/>").unwrap();
        assert_eq!(doc.element_name(doc.root), Some("svg"));
    }
}
