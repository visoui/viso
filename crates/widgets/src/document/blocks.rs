//! The block tree a document builds its nodes from, and the fold that
//! builds it from a parse's events — CommonMark's, or those the HTML reader
//! makes — each top-level block with the source it came from.

use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{Alignment, BlockQuoteKind, Event, Tag, TagEnd};
use viso_ui::{Rgba, SpanStyle, TextSpan};

use super::DocumentStyle;

/// A run of text and the stretches of it drawn their own way.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Inline {
    pub text: String,
    pub spans: Vec<TextSpan>,
    /// The formulas in it, in order, each at its placeholder.
    pub math: Vec<InlineMath>,
}

/// A formula in a run of text: the byte of the text its placeholder
/// [`MATH_MARK`] starts at, its source, and whether it was displayed.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct InlineMath {
    pub at: usize,
    pub source: String,
    pub display: bool,
}

/// What stands in a run's text for a formula until it is typeset.
pub(super) const MATH_MARK: char = '\u{fffc}';

impl Inline {
    /// A formula, in place of its source, in `style`.
    fn push_math(&mut self, source: &str, display: bool, style: &SpanStyle) {
        let at = self.text.len();
        self.push(MATH_MARK.encode_utf8(&mut [0; 4]), style);
        self.math.push(InlineMath {
            at,
            source: source.trim().to_owned(),
            display,
        });
    }

    fn push(&mut self, piece: &str, style: &SpanStyle) {
        if piece.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(piece);
        let end = self.text.len();
        if *style == SpanStyle::default() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.range.end == start
            && last.style == *style
        {
            last.range.end = end;
            return;
        }
        self.spans.push(TextSpan {
            range: start..end,
            style: style.clone(),
        });
    }

    /// Without its trailing whitespace, which a hard break at the end of a
    /// paragraph leaves.
    fn trimmed(mut self) -> Self {
        let end = self.text.trim_end().len();
        if end < self.text.len() {
            self.text.truncate(end);
            self.spans.retain_mut(|s| {
                s.range.end = s.range.end.min(end);
                s.range.start < s.range.end
            });
        }
        self
    }

    /// The run with the space at both its ends cut, as a paragraph's text
    /// beside a displayed formula has.
    fn trimmed_both(self) -> Self {
        let mut run = self.trimmed();
        let cut = run.text.len() - run.text.trim_start().len();
        if cut > 0 {
            run.text.drain(..cut);
            run.spans.retain_mut(|s| {
                s.range.start = s.range.start.saturating_sub(cut);
                s.range.end = s.range.end.saturating_sub(cut);
                s.range.start < s.range.end
            });
            for math in &mut run.math {
                math.at = math.at.saturating_sub(cut);
            }
        }
        run
    }
}

/// A GitHub alert: a block quote that opens with `[!NOTE]` and its kin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// A task list item's box: whether it is checked, and where its `[ ]` is in
/// the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Task {
    pub checked: bool,
    pub at: usize,
}

#[derive(Debug, PartialEq)]
pub(super) struct Item {
    pub task: Option<Task>,
    pub blocks: Vec<Block>,
}

/// A picture: where it is, its text alternative, and where it leads when a
/// link holds it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Picture {
    pub url: String,
    pub alt: String,
    pub link: Option<Arc<str>>,
    /// The picture's own bytes, an SVG written in the document: shown
    /// without asking the resolver.
    pub data: Option<Arc<[u8]>>,
}

/// How a table's column sits in its cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Start,
    Center,
    End,
}

#[derive(Debug, PartialEq)]
pub(super) enum Block {
    Paragraph(Inline),
    Heading {
        level: u8,
        text: Inline,
    },
    Quote {
        alert: Option<Alert>,
        blocks: Vec<Block>,
    },
    List {
        /// The first item's number, for an ordered list.
        start: Option<u64>,
        /// No blank line separates its items.
        tight: bool,
        items: Vec<Item>,
    },
    Code(String),
    Table {
        columns: Vec<Column>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
    Picture(Picture),
    /// A formula displayed on a line of its own.
    Math(String),
    /// A paragraph broken by displayed formulas: its text and formulas in
    /// order.
    Parts(Vec<Block>),
    Footnote {
        label: String,
        blocks: Vec<Block>,
    },
    /// A disclosure: its summary always shown, its blocks while open.
    Details {
        summary: Inline,
        open: bool,
        blocks: Vec<Block>,
    },
}

impl Block {
    /// Each task box in the block, in source order.
    pub(super) fn tasks(&self, out: &mut Vec<Task>) {
        match self {
            Block::Quote { blocks, .. }
            | Block::Footnote { blocks, .. }
            | Block::Details { blocks, .. } => {
                blocks.iter().for_each(|b| b.tasks(out));
            }
            Block::List { items, .. } => {
                for item in items {
                    out.extend(item.task);
                    item.blocks.iter().for_each(|b| b.tasks(out));
                }
            }
            _ => {}
        }
    }
}

/// A top-level block and the bytes of the source it came from.
#[derive(Debug)]
pub(super) struct Top {
    pub block: Block,
    pub range: Range<usize>,
}

/// A parse: the top-level blocks, and the definitions that reach every
/// block — Markdown's link references — as one text that changes when any of
/// them does.
pub(super) struct Parsed {
    pub blocks: Vec<Top>,
    pub defs: String,
}

/// What a block being folded holds so far.
enum Frame {
    Quote {
        alert: Option<Alert>,
        blocks: Vec<Block>,
    },
    List {
        start: Option<u64>,
        tight: bool,
        items: Vec<Item>,
    },
    Item {
        task: Option<Task>,
        blocks: Vec<Block>,
    },
    Footnote {
        label: String,
        blocks: Vec<Block>,
    },
    Table {
        columns: Vec<Column>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
        row: Vec<Inline>,
    },
    Details {
        summary: Inline,
        open: bool,
        blocks: Vec<Block>,
    },
}

/// What the open run of text becomes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Paragraph,
    /// A tight list item's text, which no paragraph wraps.
    Implicit,
    Heading(u8),
    Cell,
    Code,
}

struct Open {
    run: Run,
    text: Inline,
    /// A paragraph's text and formulas before a displayed formula broke it.
    parts: Vec<Block>,
    /// The pictures in it, and whether it holds anything else: a paragraph
    /// of pictures alone shows them.
    pictures: Vec<Picture>,
    words: bool,
}

/// The inline styles open where the text is.
#[derive(Default)]
struct Marks {
    emphasis: u16,
    strong: u16,
    strike: u16,
    underline: u16,
    superscript: u16,
    subscript: u16,
    code: u16,
    mark: u16,
    links: Vec<Arc<str>>,
}

/// The fill behind `<mark>`ed text.
const MARK: Rgba = Rgba {
    r: 1.0,
    g: 0.87,
    b: 0.35,
    a: 0.55,
};

impl Marks {
    fn style(&self, look: &DocumentStyle) -> SpanStyle {
        let mut style = SpanStyle::default();
        if self.strong > 0 {
            style = style.bold();
        }
        if self.emphasis > 0 {
            style = style.italic();
        }
        if self.strike > 0 {
            style = style.strikethrough();
        }
        if self.underline > 0 {
            style = style.underline();
        }
        if self.superscript > 0 {
            style = style.superscript();
        } else if self.subscript > 0 {
            style = style.subscript();
        }
        if self.code > 0 {
            style = style
                .monospace()
                .scale(look.code_scale)
                .background(look.code_background);
        }
        if self.mark > 0 {
            style = style.background(MARK);
        }
        if let Some(link) = self.links.last() {
            style = style.link(Arc::clone(link)).color(look.link);
        }
        style
    }
}

pub(super) struct Fold<'a> {
    look: &'a DocumentStyle,
    base: usize,
    tops: Vec<Top>,
    /// Where the top-level block being folded starts in the source, and
    /// where the event being folded ends.
    top: usize,
    at: usize,
    frames: Vec<Frame>,
    open: Option<Open>,
    marks: Marks,
    /// The picture whose text alternative is being read.
    picture: Option<Picture>,
    /// How deep in a metadata block, whose content shows nothing.
    skip: u32,
    /// The markup of the HTML block being read, `None` outside one.
    html: Option<String>,
    /// A summary is being read: the open run's text is its.
    summary: bool,
    /// The markup of an SVG written among a paragraph's words, being read.
    svg: Option<String>,
}

impl<'a> Fold<'a> {
    /// A fold of a source that starts at byte `base` of the document.
    pub(super) fn new(look: &'a DocumentStyle, base: usize) -> Self {
        Fold {
            look,
            base,
            tops: Vec::new(),
            top: base,
            at: base,
            frames: Vec::new(),
            open: None,
            marks: Marks::default(),
            picture: None,
            skip: 0,
            html: None,
            summary: false,
            svg: None,
        }
    }

    /// The top-level blocks folded.
    pub(super) fn finish(mut self) -> Vec<Top> {
        if self.open.as_ref().is_some_and(|o| o.run == Run::Cell) {
            self.end(TagEnd::TableCell);
        }
        self.close();
        while !self.frames.is_empty() {
            let end = match self.frames.last() {
                Some(Frame::Quote { .. }) => TagEnd::BlockQuote(None),
                Some(Frame::List { .. }) => TagEnd::List(false),
                Some(Frame::Item { .. }) => TagEnd::Item,
                Some(Frame::Footnote { .. }) => TagEnd::FootnoteDefinition,
                Some(Frame::Table { .. }) => TagEnd::Table,
                Some(Frame::Details { .. }) => {
                    self.end_details();
                    continue;
                }
                None => break,
            };
            self.end(end);
        }
        self.tops
    }

    /// Open a disclosure, shown open when `open`.
    pub(super) fn details(&mut self, open: bool) {
        self.close();
        self.frames.push(Frame::Details {
            summary: Inline::default(),
            open,
            blocks: Vec::new(),
        });
    }

    /// Start or end the summary of the innermost disclosure: the text
    /// between is its.
    pub(super) fn summary(&mut self, start: bool) {
        if start {
            self.close();
            self.open(Run::Paragraph);
            self.summary = true;
            return;
        }
        if !std::mem::take(&mut self.summary) {
            return;
        }
        let text = self.open.take().map(|o| o.text.trimmed_both());
        if let (Some(text), Some(Frame::Details { summary, .. })) = (text, self.frames.last_mut()) {
            *summary = text;
        }
    }

    /// Close the innermost disclosure.
    pub(super) fn end_details(&mut self) {
        self.summary(false);
        self.close();
        if !matches!(self.frames.last(), Some(Frame::Details { .. })) {
            return;
        }
        if let Some(Frame::Details {
            summary,
            open,
            blocks,
        }) = self.frames.pop()
        {
            self.emit(Block::Details {
                summary,
                open,
                blocks,
            });
        }
    }

    /// An SVG written in the document, `markup` from `<svg` to `</svg>`,
    /// shown as a picture.
    pub(super) fn inline_svg(&mut self, markup: &str) {
        let picture = Picture {
            url: String::new(),
            alt: String::new(),
            link: self.marks.links.last().cloned(),
            data: Some(Arc::from(markup.as_bytes())),
        };
        self.opened().pictures.push(picture);
    }

    /// The tags of a Markdown HTML block that mean something here: a
    /// disclosure's start, summary and end, and an SVG.
    fn html_block(&mut self, markup: &str) {
        let mut at = 0;
        while let Some(i) = markup[at..].find('<') {
            let start = at + i;
            let Some(len) = markup[start..].find('>') else {
                break;
            };
            let end = start + len + 1;
            let tag = &markup[start + 1..end - 1];
            let (closing, body) = match tag.strip_prefix('/') {
                Some(b) => (true, b),
                None => (false, tag),
            };
            let name: String = body
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_lowercase())
                .collect();
            at = end;
            match (name.as_str(), closing) {
                ("details", false) => {
                    let open = body[name.len()..]
                        .split(|c: char| c.is_whitespace() || c == '/')
                        .any(|a| {
                            a.eq_ignore_ascii_case("open")
                                || a.to_ascii_lowercase().starts_with("open=")
                        });
                    self.details(open);
                }
                ("details", true) => self.end_details(),
                ("summary", false) => {
                    let close = markup[at..]
                        .to_ascii_lowercase()
                        .find("</summary")
                        .map_or(markup.len(), |i| at + i);
                    self.summary(true);
                    let text = strip_tags(&markup[at..close]);
                    self.text(text.trim());
                    self.summary(false);
                    at = close;
                }
                ("svg", false) => {
                    let close = markup[start..]
                        .to_ascii_lowercase()
                        .find("</svg>")
                        .map_or(markup.len(), |i| start + i + "</svg>".len());
                    self.inline_svg(&markup[start..close]);
                    self.close();
                    at = close;
                }
                _ => {}
            }
        }
    }

    /// Fold `event`, whose source is `range` of the parsed text.
    pub(super) fn event(&mut self, event: Event<'_>, range: Range<usize>) {
        if let Some(markup) = &mut self.html {
            match event {
                Event::Html(text) => markup.push_str(&text),
                Event::End(TagEnd::HtmlBlock) => {
                    let markup = self.html.take().unwrap_or_default();
                    self.at = self.base + range.end;
                    self.html_block(&markup);
                }
                _ => {}
            }
            return;
        }
        if let Some(markup) = &mut self.svg {
            match &event {
                Event::InlineHtml(html) | Event::Html(html) => markup.push_str(html),
                Event::Text(text) => markup.push_str(text),
                Event::SoftBreak | Event::HardBreak => markup.push('\n'),
                _ => {}
            }
            if markup.to_ascii_lowercase().contains("</svg") {
                let markup = self.svg.take().unwrap_or_default();
                self.inline_svg(&markup);
            }
            return;
        }
        if self.skip > 0 {
            match event {
                Event::Start(Tag::HtmlBlock | Tag::MetadataBlock(_)) => self.skip += 1,
                Event::End(TagEnd::HtmlBlock | TagEnd::MetadataBlock(_)) => self.skip -= 1,
                _ => {}
            }
            return;
        }
        let at_top = self.frames.is_empty() && self.open.is_none();
        if at_top && matches!(event, Event::Start(_) | Event::Rule) {
            self.top = self.base + range.start;
        }
        self.at = self.base + range.end;
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.picture {
                Some(picture) => picture.alt.push_str(&text),
                None => self.text(&text),
            },
            Event::Code(code) => {
                self.marks.code += 1;
                self.text(&code);
                self.marks.code -= 1;
            }
            Event::InlineMath(math) => self.math(&math, false),
            Event::DisplayMath(math) => self.math(&math, true),
            Event::InlineHtml(html) => self.inline_html(&html),
            Event::Html(_) => {}
            Event::FootnoteReference(label) => {
                self.marks.superscript += 1;
                self.text(&label);
                self.marks.superscript -= 1;
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Rule => {
                self.close_implicit();
                self.emit(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                if let Some(Frame::Item { task, .. }) = self.frames.last_mut() {
                    *task = Some(Task {
                        checked,
                        at: self.base + range.start,
                    });
                }
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {
                self.close_implicit();
                let n = self.frames.len();
                if n >= 2
                    && matches!(self.frames[n - 1], Frame::Item { .. })
                    && let Frame::List { tight, .. } = &mut self.frames[n - 2]
                {
                    *tight = false;
                }
                self.open(Run::Paragraph);
            }
            Tag::Heading { level, .. } => {
                self.close_implicit();
                self.open(Run::Heading(level as u8));
            }
            Tag::CodeBlock(_) => {
                self.close_implicit();
                self.open(Run::Code);
            }
            Tag::BlockQuote(kind) => {
                self.close_implicit();
                self.frames.push(Frame::Quote {
                    alert: kind.map(alert),
                    blocks: Vec::new(),
                });
            }
            Tag::List(start) => {
                self.close_implicit();
                self.frames.push(Frame::List {
                    start,
                    tight: true,
                    items: Vec::new(),
                });
            }
            Tag::Item => self.frames.push(Frame::Item {
                task: None,
                blocks: Vec::new(),
            }),
            Tag::FootnoteDefinition(label) => {
                self.close_implicit();
                self.frames.push(Frame::Footnote {
                    label: label.into_string(),
                    blocks: Vec::new(),
                });
            }
            Tag::Table(columns) => {
                self.close_implicit();
                self.frames.push(Frame::Table {
                    columns: columns.into_iter().map(column).collect(),
                    head: Vec::new(),
                    rows: Vec::new(),
                    row: Vec::new(),
                });
            }
            Tag::TableCell => self.open(Run::Cell),
            Tag::Emphasis => self.marks.emphasis += 1,
            Tag::Strong => self.marks.strong += 1,
            Tag::Strikethrough => self.marks.strike += 1,
            Tag::Superscript => self.marks.superscript += 1,
            Tag::Subscript => self.marks.subscript += 1,
            Tag::Link { dest_url, .. } => self.marks.links.push(Arc::from(&*dest_url)),
            Tag::Image { dest_url, .. } => {
                self.picture = Some(Picture {
                    url: dest_url.into_string(),
                    alt: String::new(),
                    link: self.marks.links.last().cloned(),
                    data: None,
                });
            }
            Tag::HtmlBlock => {
                self.close_implicit();
                self.html = Some(String::new());
            }
            Tag::MetadataBlock(_) => self.skip += 1,
            Tag::TableHead
            | Tag::TableRow
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock => self.close(),
            TagEnd::TableCell => {
                let text = self.open.take().map(|o| o.text).unwrap_or_default();
                if let Some(Frame::Table { row, .. }) = self.frames.last_mut() {
                    row.push(text);
                }
            }
            TagEnd::TableHead => {
                if let Some(Frame::Table { head, row, .. }) = self.frames.last_mut() {
                    *head = std::mem::take(row);
                }
            }
            TagEnd::TableRow => {
                if let Some(Frame::Table { rows, row, .. }) = self.frames.last_mut() {
                    rows.push(std::mem::take(row));
                }
            }
            TagEnd::Item => {
                self.close_implicit();
                if let Some(Frame::Item { task, blocks }) = self.frames.pop()
                    && let Some(Frame::List { items, .. }) = self.frames.last_mut()
                {
                    items.push(Item { task, blocks });
                }
            }
            TagEnd::BlockQuote(_)
            | TagEnd::List(_)
            | TagEnd::FootnoteDefinition
            | TagEnd::Table => {
                self.close_implicit();
                let block = match self.frames.pop() {
                    Some(Frame::Quote { alert, blocks }) => Block::Quote { alert, blocks },
                    Some(Frame::List {
                        start,
                        tight,
                        items,
                    }) => Block::List {
                        start,
                        tight,
                        items,
                    },
                    Some(Frame::Footnote { label, blocks }) => Block::Footnote { label, blocks },
                    Some(Frame::Table {
                        mut columns,
                        head,
                        mut rows,
                        row,
                    }) => {
                        if !row.is_empty() {
                            rows.push(row);
                        }
                        let widest = rows.iter().map(Vec::len).fold(head.len(), usize::max);
                        if columns.len() < widest {
                            columns.resize(widest, Column::Start);
                        }
                        Block::Table {
                            columns,
                            head,
                            rows,
                        }
                    }
                    Some(Frame::Item { .. }) | None => return,
                    // A disclosure the container holds ends with it.
                    Some(details @ Frame::Details { .. }) => {
                        self.frames.push(details);
                        self.end_details();
                        return self.end(tag);
                    }
                };
                self.emit(block);
            }
            TagEnd::Emphasis => self.marks.emphasis -= 1,
            TagEnd::Strong => self.marks.strong -= 1,
            TagEnd::Strikethrough => self.marks.strike -= 1,
            TagEnd::Superscript => self.marks.superscript -= 1,
            TagEnd::Subscript => self.marks.subscript -= 1,
            TagEnd::Link => {
                self.marks.links.pop();
            }
            TagEnd::Image => {
                if let Some(picture) = self.picture.take() {
                    self.marks.emphasis += 1;
                    let alt = if picture.alt.is_empty() {
                        "image"
                    } else {
                        &picture.alt
                    };
                    let style = self.marks.style(self.look);
                    self.marks.emphasis -= 1;
                    let open = self.opened();
                    open.text.push(alt, &style);
                    open.pictures.push(picture);
                }
            }
            TagEnd::HtmlBlock
            | TagEnd::MetadataBlock(_)
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition => {}
        }
    }

    fn open(&mut self, run: Run) {
        self.open = Some(Open {
            run,
            text: Inline::default(),
            parts: Vec::new(),
            pictures: Vec::new(),
            words: false,
        });
    }

    /// The open run, a tight item's text opening when none is.
    fn opened(&mut self) -> &mut Open {
        if self.open.is_none() {
            self.open(Run::Implicit);
        }
        self.open.as_mut().expect("opened above")
    }

    fn text(&mut self, text: &str) {
        let style = self.marks.style(self.look);
        let open = self.opened();
        if open.run == Run::Code {
            open.text.text.push_str(text);
            return;
        }
        open.words |= !text.trim().is_empty();
        open.text.push(text, &style);
    }

    /// A formula: inline in the open run, or displayed. A displayed one
    /// breaks a paragraph's text to stand on its own line; in a heading or
    /// a table's cell it stays in the text, set as displayed.
    fn math(&mut self, source: &str, display: bool) {
        let style = self.marks.style(self.look);
        let open = self.opened();
        if open.run == Run::Code {
            open.text.text.push_str(source);
            return;
        }
        if display && matches!(open.run, Run::Paragraph | Run::Implicit) {
            let text = std::mem::take(&mut open.text);
            if std::mem::take(&mut open.words) {
                open.parts.push(Block::Paragraph(text.trimmed_both()));
            }
            open.parts.push(Block::Math(source.trim().to_owned()));
            return;
        }
        open.words = true;
        open.text.push_math(source, display, &style);
    }

    /// An inline tag of Markdown's: the line break, and the styles the
    /// GitHub sanitizer keeps. Any other tag shows nothing; the text between
    /// shows as text.
    fn inline_html(&mut self, html: &str) {
        let tag = html.trim();
        let Some(tag) = tag.strip_prefix('<') else {
            return;
        };
        let (closing, tag) = match tag.strip_prefix('/') {
            Some(tag) => (true, tag),
            None => (false, tag),
        };
        let name: String = tag
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if name == "br" {
            self.text("\n");
            return;
        }
        if name == "svg" && !closing {
            self.svg = Some(html.to_owned());
            if html.to_ascii_lowercase().contains("</svg") {
                let markup = self.svg.take().unwrap_or_default();
                self.inline_svg(&markup);
            }
            return;
        }
        if !tag.trim_end_matches('>').ends_with('/') {
            self.style_tag(&name, closing);
        }
    }

    /// Open (or close) the inline style the tag `name` names; whether it
    /// names one.
    pub(super) fn style_tag(&mut self, name: &str, closing: bool) -> bool {
        let mark = match name {
            "b" | "strong" => &mut self.marks.strong,
            "i" | "em" | "cite" | "var" => &mut self.marks.emphasis,
            "s" | "del" | "strike" => &mut self.marks.strike,
            "u" | "ins" => &mut self.marks.underline,
            "sup" => &mut self.marks.superscript,
            "sub" => &mut self.marks.subscript,
            "code" | "kbd" | "samp" | "tt" => &mut self.marks.code,
            "mark" => &mut self.marks.mark,
            _ => return false,
        };
        *mark = if closing {
            mark.saturating_sub(1)
        } else {
            *mark + 1
        };
        true
    }

    /// Close the open run into the block it is.
    fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        match open.run {
            Run::Paragraph | Run::Implicit if !open.parts.is_empty() => {
                let mut parts = open.parts;
                if open.words {
                    parts.push(Block::Paragraph(open.text.trimmed_both()));
                }
                match parts.len() {
                    1 => self.emit(parts.pop().expect("one part")),
                    _ => self.emit(Block::Parts(parts)),
                }
            }
            Run::Paragraph | Run::Implicit => {
                if !open.words && !open.pictures.is_empty() {
                    for picture in open.pictures {
                        self.emit(Block::Picture(picture));
                    }
                } else if open.words {
                    self.emit(Block::Paragraph(open.text.trimmed()));
                }
            }
            Run::Heading(level) => self.emit(Block::Heading {
                level,
                text: open.text.trimmed(),
            }),
            Run::Code => {
                let mut code = open.text.text;
                if code.ends_with('\n') {
                    code.pop();
                }
                self.emit(Block::Code(code));
            }
            Run::Cell => {}
        }
    }

    fn close_implicit(&mut self) {
        if self.open.as_ref().is_some_and(|o| o.run == Run::Implicit) {
            self.close();
        }
    }

    fn emit(&mut self, block: Block) {
        match self.frames.last_mut() {
            None => self.tops.push(Top {
                block,
                range: self.top..self.at,
            }),
            Some(
                Frame::Quote { blocks, .. }
                | Frame::Item { blocks, .. }
                | Frame::Footnote { blocks, .. }
                | Frame::Details { blocks, .. },
            ) => blocks.push(block),
            Some(Frame::List { .. } | Frame::Table { .. }) => {}
        }
    }
}

/// `markup`'s text without its tags.
fn strip_tags(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut inside = false;
    for c in markup.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            c if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

fn alert(kind: BlockQuoteKind) -> Alert {
    match kind {
        BlockQuoteKind::Note => Alert::Note,
        BlockQuoteKind::Tip => Alert::Tip,
        BlockQuoteKind::Important => Alert::Important,
        BlockQuoteKind::Warning => Alert::Warning,
        BlockQuoteKind::Caution => Alert::Caution,
    }
}

fn column(align: Alignment) -> Column {
    match align {
        Alignment::None | Alignment::Left => Column::Start,
        Alignment::Center => Column::Center,
        Alignment::Right => Column::End,
    }
}
