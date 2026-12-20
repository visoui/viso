//! Markdown read into a rich text document's blocks and written back from
//! them, and a Markdown source reparsed a block at a time as it is edited.
//!
//! What is read is a CommonMark subset: ATX headings, paragraphs, bulleted,
//! numbered and task list items nested by indentation, block quotes, fenced
//! code blocks with their language, rules; inline, `**strong**`, `*emphasis*`
//! (and their underscore forms), `~~strikethrough~~`, `` `code` ``,
//! `[links](href)`, backslash escapes, and the HTML a rich text needs for
//! what Markdown lacks: `<u>underline</u>` and
//! `<span style="color:#rrggbb">color</span>`. A paragraph's line breaks are
//! kept as its own. Written back, a document reads again as the same blocks:
//! the round trip is stable for this subset.
//!
//! [`MarkdownSource`] keeps a source as one piece of text for each block it
//! parses to — the block's lines and the blank lines after it — so an edit
//! reparses only the blocks it touches, from the start of the block before
//! the edit to the first block boundary past it the old parse shares, and
//! says which blocks gave way to which. A one-character edit in a long
//! document reparses a few blocks, not the document.

use std::ops::Range;

use viso_math::{linear_to_srgb, srgb_to_linear};
use viso_ui::Rgba;

use crate::rich_text::{Block, BlockKind, Mark, MarkKind, MarkSpan, Splice};

/// The blocks `src` reads as; at least one.
pub fn parse(src: &str) -> Vec<Block> {
    parse_ranges(src).into_iter().map(|(_, b)| b).collect()
}

/// `blocks` written as Markdown.
pub fn to_markdown(blocks: &[Block]) -> String {
    let numbers = list_numbers(blocks);
    let mut out = String::new();
    for (i, &number) in numbers.iter().enumerate() {
        write_entry(blocks, i, number, &mut out);
    }
    out
}

/// The number list item `i` of `blocks` shows, if it is a numbered one: its
/// run's first number counted on over the items at its depth before it.
pub fn list_number(blocks: &[Block], i: usize) -> Option<u32> {
    let BlockKind::Ordered { depth, start } = blocks[i].kind else {
        return None;
    };
    let (mut first, mut count) = (start, 0);
    for b in blocks[..i].iter().rev() {
        match b.kind {
            BlockKind::Ordered { depth: d, start } if d == depth => {
                first = start;
                count += 1;
            }
            ref k if k.depth().is_some_and(|d| d > depth) => {}
            _ => break,
        }
    }
    Some(first.saturating_add(count))
}

/// The number each block shows: a numbered list item's, `0` for the rest.
pub fn list_numbers(blocks: &[Block]) -> Vec<u32> {
    let mut out = Vec::with_capacity(blocks.len());
    list_numbers_into(blocks, &mut out);
    out
}

/// [`list_numbers`] into `out`, cleared first, so a caller numbering again
/// keeps its buffer.
pub fn list_numbers_into(blocks: &[Block], out: &mut Vec<u32>) {
    out.clear();
    let mut next: [Option<u32>; BlockKind::MAX_DEPTH as usize + 1] = Default::default();
    out.extend(blocks.iter().map(|b| {
        let Some(depth) = b.kind.depth() else {
            next = Default::default();
            return 0;
        };
        let d = depth as usize;
        for n in &mut next[d + 1..] {
            *n = None;
        }
        match b.kind {
            BlockKind::Ordered { start, .. } => {
                let n = next[d].unwrap_or(start);
                next[d] = Some(n.saturating_add(1));
                n
            }
            _ => {
                next[d] = None;
                0
            }
        }
    }));
}

/// The numbers blocks `range` show, numbered from the start of the list
/// they stand in: one pass over the list, not one per item.
fn numbers_over(blocks: &[Block], range: Range<usize>) -> Vec<u32> {
    let mut lo = range.start.min(blocks.len());
    while lo > 0 && blocks[lo - 1].kind.is_list() {
        lo -= 1;
    }
    let end = range.end.min(blocks.len());
    let mut out = list_numbers(&blocks[lo..end]);
    out.drain(..range.start.min(end) - lo);
    out
}

// ---------------------------------------------------------------------------
// Writing.
// ---------------------------------------------------------------------------

/// Appends block `i` of `blocks` and what separates it from the next.
/// `number` is the number it shows, `0` unless it is a numbered item.
fn write_entry(blocks: &[Block], i: usize, number: u32, out: &mut String) {
    let b = &blocks[i];
    let number = matches!(b.kind, BlockKind::Ordered { .. }).then_some(number);
    write_block(b, number, out);
    out.push('\n');
    match blocks.get(i + 1) {
        Some(next) if b.kind.is_list() && next.kind.is_list() => {}
        Some(_) => out.push('\n'),
        None => {}
    }
}

/// The text block `i`, showing `number`, is written as, with what follows
/// it.
fn entry(blocks: &[Block], i: usize, number: u32) -> String {
    let mut out = String::new();
    write_entry(blocks, i, number, &mut out);
    out
}

fn write_block(b: &Block, number: Option<u32>, out: &mut String) {
    let indent = |depth: u8| "    ".repeat(depth as usize);
    match &b.kind {
        BlockKind::Paragraph => write_lines(b, "", "", out),
        BlockKind::Heading(n) => {
            out.push_str(&"#".repeat(*n as usize));
            out.push(' ');
            let mut one = b.clone();
            one.text = one.text.replace('\n', " ");
            write_inline(&one, out, true);
        }
        BlockKind::Bullet { depth } => {
            let pad = indent(*depth);
            write_lines(b, &format!("{pad}- "), &format!("{pad}  "), out);
        }
        BlockKind::Ordered { depth, .. } => {
            let pad = indent(*depth);
            let marker = format!("{pad}{}. ", number.unwrap_or(1));
            let cont = " ".repeat(marker.len());
            write_lines(b, &marker, &cont, out);
        }
        BlockKind::Task { depth, checked } => {
            let pad = indent(*depth);
            let check = if *checked { "x" } else { " " };
            write_lines(b, &format!("{pad}- [{check}] "), &format!("{pad}  "), out);
        }
        BlockKind::Quote => {
            let mut line = String::new();
            write_inline(b, &mut line, false);
            for (k, l) in line.split('\n').enumerate() {
                if k > 0 {
                    out.push('\n');
                }
                out.push('>');
                if !l.is_empty() {
                    out.push(' ');
                    out.push_str(l);
                }
            }
        }
        BlockKind::Code { language } => {
            let longest = longest_run(&b.text, '`');
            let fence = "`".repeat(longest.max(2) + 1);
            out.push_str(&fence);
            out.push_str(language);
            out.push('\n');
            if !b.text.is_empty() {
                out.push_str(&b.text);
                out.push('\n');
            }
            out.push_str(&fence);
        }
        BlockKind::Rule => out.push_str("---"),
    }
}

/// Writes `b`'s text after `first`, each line after the first after `cont`.
fn write_lines(b: &Block, first: &str, cont: &str, out: &mut String) {
    let mut text = String::new();
    write_inline(b, &mut text, true);
    for (k, line) in text.split('\n').enumerate() {
        if k > 0 {
            out.push('\n');
            out.push_str(cont);
        } else {
            out.push_str(first);
        }
        out.push_str(line);
    }
}

/// The longest run of `c` in `text`.
fn longest_run(text: &str, c: char) -> usize {
    let (mut best, mut run) = (0, 0);
    for ch in text.chars() {
        run = if ch == c { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

/// The order marks open in, the outermost first.
fn rank(kind: MarkKind) -> u8 {
    match kind {
        MarkKind::Link => 0,
        MarkKind::Color => 1,
        MarkKind::Underline => 2,
        MarkKind::Bold => 3,
        MarkKind::Italic => 4,
        MarkKind::Strike => 5,
        MarkKind::Code => 6,
    }
}

/// Whether a mark's delimiters must touch no space inside.
fn flanks(kind: MarkKind) -> bool {
    matches!(kind, MarkKind::Bold | MarkKind::Italic | MarkKind::Strike)
}

fn open_tag(mark: &Mark, out: &mut String) {
    match mark {
        Mark::Bold => out.push_str("**"),
        Mark::Italic => out.push('*'),
        Mark::Strike => out.push_str("~~"),
        Mark::Underline => out.push_str("<u>"),
        Mark::Color(c) => {
            out.push_str("<span style=\"color:");
            out.push_str(&hex(*c));
            out.push_str("\">");
        }
        Mark::Link(_) => out.push('['),
        Mark::Code => {}
    }
}

fn close_tag(mark: &Mark, out: &mut String) {
    match mark {
        Mark::Bold => out.push_str("**"),
        Mark::Italic => out.push('*'),
        Mark::Strike => out.push_str("~~"),
        Mark::Underline => out.push_str("</u>"),
        Mark::Color(_) => out.push_str("</span>"),
        Mark::Link(href) => {
            out.push_str("](");
            if href.contains([' ', '(', ')', '<', '>']) {
                out.push('<');
                out.push_str(href);
                out.push('>');
            } else {
                out.push_str(href);
            }
            out.push(')');
        }
        Mark::Code => {}
    }
}

/// `c` as `#rrggbb`, or `#rrggbbaa` when it is not opaque.
fn hex(c: Rgba) -> String {
    let to = |v: f32| (linear_to_srgb(v.clamp(0.0, 1.0)) * 255.0).round() as u8;
    let a = (c.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    if a == 255 {
        format!("#{:02x}{:02x}{:02x}", to(c.r), to(c.g), to(c.b))
    } else {
        format!("#{:02x}{:02x}{:02x}{a:02x}", to(c.r), to(c.g), to(c.b))
    }
}

/// The color `#rrggbb` or `#rrggbbaa` names.
fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.strip_prefix('#')?;
    if !(h.len() == 6 || h.len() == 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let lin = |v: u8| srgb_to_linear(f32::from(v) / 255.0);
    let a = if h.len() == 8 { byte(6)? } else { 255 };
    Some(Rgba::new(
        lin(byte(0)?),
        lin(byte(2)?),
        lin(byte(4)?),
        f32::from(a) / 255.0,
    ))
}

/// Writes `b`'s text and marks inline; with `lines`, each line's start is
/// kept from reading as a block of its own.
fn write_inline(b: &Block, out: &mut String, lines: bool) {
    let text = &b.text;
    // The marks as written: flanking ones off the space at their ends.
    let mut spans: Vec<MarkSpan> = b
        .marks
        .iter()
        .filter_map(|s| {
            let mut s = s.clone();
            if flanks(s.mark.kind()) {
                let inner = &text[s.start..s.end];
                let lead = inner.len() - inner.trim_start().len();
                let trail = inner.len() - inner.trim_end().len();
                s.start += lead;
                s.end = s.end.saturating_sub(trail).max(s.start);
            }
            (s.start < s.end).then_some(s)
        })
        .collect();
    spans.sort_by_key(|s| s.start);
    let code: Vec<Range<usize>> = spans
        .iter()
        .filter(|s| s.mark == Mark::Code)
        .map(MarkSpan::range)
        .collect();
    let inside_code = |x: usize| code.iter().any(|r| r.start < x && x < r.end);
    let mut cuts: Vec<usize> = vec![0, text.len()];
    for s in &spans {
        cuts.push(s.start);
        cuts.push(s.end);
    }
    cuts.retain(|&x| !inside_code(x));
    cuts.sort_unstable();
    cuts.dedup();
    let mut stack: Vec<Mark> = Vec::new();
    // The byte of a numbered line's dot written escaped.
    let mut escape_at = None;
    let mut at_line_start = true;
    for w in cuts.windows(2) {
        let (from, to) = (w[0], w[1]);
        let active: Vec<&MarkSpan> = spans
            .iter()
            .filter(|s| s.start <= from && to <= s.end)
            .collect();
        let has = |m: &Mark| active.iter().any(|s| s.mark == *m);
        // Close down to the deepest mark that ends here.
        if let Some(k) = stack.iter().position(|m| !has(m)) {
            while stack.len() > k {
                let m = stack.pop().expect("open");
                close_tag(&m, out);
            }
        }
        let mut opening: Vec<&MarkSpan> = active
            .iter()
            .copied()
            .filter(|s| s.mark != Mark::Code && !stack.contains(&s.mark))
            .collect();
        opening.sort_by_key(|s| (std::cmp::Reverse(s.end), rank(s.mark.kind())));
        let segment = &text[from..to];
        let is_code = has(&Mark::Code);
        for s in opening {
            open_tag(&s.mark, out);
            stack.push(s.mark.clone());
            at_line_start = false;
        }
        if is_code {
            write_code(segment, out);
            at_line_start = false;
            continue;
        }
        for (k, c) in segment.char_indices() {
            let at = from + k;
            if lines && at_line_start {
                at_line_start = false;
                match line_start_escape(&text[at..]) {
                    LineStart::Plain => {}
                    LineStart::Escape => out.push('\\'),
                    LineStart::EscapeAt(d) => escape_at = Some(at + d),
                }
            }
            if escape_at == Some(at) {
                out.push('\\');
            }
            push_escaped(c, out);
            if c == '\n' {
                at_line_start = true;
            }
        }
    }
    while let Some(m) = stack.pop() {
        close_tag(&m, out);
    }
}

/// How a line's start is kept from reading as a block of its own.
enum LineStart {
    Plain,
    /// A backslash before its first character.
    Escape,
    /// A backslash before the byte so far in: a numbered item's dot.
    EscapeAt(usize),
}

/// How the line `rest` starts is written.
fn line_start_escape(rest: &str) -> LineStart {
    let spaced = |r: &str| r.is_empty() || r.starts_with([' ', '\t', '\n']);
    match rest.chars().next() {
        Some('#' | '>') => LineStart::Escape,
        Some('-' | '+') if spaced(&rest[1..]) || rest.starts_with("---") => LineStart::Escape,
        Some('0'..='9') => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let after = &rest[digits..];
            if digits <= 9 && after.starts_with(['.', ')']) && spaced(&after[1..]) {
                LineStart::EscapeAt(digits)
            } else {
                LineStart::Plain
            }
        }
        _ => LineStart::Plain,
    }
}

/// Writes `c` with a backslash before it when it would read as Markdown.
fn push_escaped(c: char, out: &mut String) {
    if matches!(c, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '~') {
        out.push('\\');
    }
    out.push(c);
}

/// Writes `text` as a code span.
fn write_code(text: &str, out: &mut String) {
    let fence = "`".repeat(longest_run(text, '`') + 1);
    let pad = text.starts_with('`') || text.ends_with('`');
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(text);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

// ---------------------------------------------------------------------------
// Reading blocks.
// ---------------------------------------------------------------------------

/// A line of a source: its text without its break, and where it starts.
#[derive(Clone, Copy)]
struct Line<'a> {
    text: &'a str,
    start: usize,
}

fn lines(src: &str) -> Vec<Line<'_>> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < src.len() {
        let end = src[at..].find('\n').map_or(src.len(), |i| at + i);
        let text = src[at..end].strip_suffix('\r').unwrap_or(&src[at..end]);
        out.push(Line { text, start: at });
        at = end + 1;
    }
    out
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// The spaces a line is indented by, a tab four.
fn indent_of(line: &str) -> usize {
    let mut n = 0;
    for c in line.chars() {
        match c {
            ' ' => n += 1,
            '\t' => n += 4 - n % 4,
            _ => break,
        }
    }
    n
}

/// A fence opening: its character, its length and its info string.
fn fence(t: &str) -> Option<(char, usize, &str)> {
    let c = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|&x| x == c).count();
    if n < 3 {
        return None;
    }
    let info = t[n..].trim();
    if c == '`' && info.contains('`') {
        return None;
    }
    Some((c, n, info))
}

fn heading(t: &str) -> Option<(u8, &str)> {
    let n = t.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&n) {
        return None;
    }
    let rest = &t[n..];
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let mut text = rest.trim();
    // A closing run of #s after a space goes.
    let trimmed = text.trim_end_matches('#');
    if trimmed.len() < text.len() && (trimmed.is_empty() || trimmed.ends_with([' ', '\t'])) {
        text = trimmed.trim_end();
    }
    Some((n as u8, text))
}

fn rule(t: &str) -> bool {
    let Some(c) = t.chars().next().filter(|c| matches!(c, '-' | '*' | '_')) else {
        return false;
    };
    t.chars().filter(|&x| x == c).count() >= 3 && t.chars().all(|x| x == c || x == ' ' || x == '\t')
}

/// A list item's marker: whether numbered (and its number), and the text
/// after it.
fn list_marker(t: &str) -> Option<(Option<u32>, &str)> {
    fn after(rest: &str) -> Option<&str> {
        if rest.is_empty() {
            Some("")
        } else if rest.starts_with([' ', '\t']) {
            Some(rest.trim_start_matches([' ', '\t']))
        } else {
            None
        }
    }
    if let Some(rest) = t.strip_prefix(['-', '*', '+']) {
        return after(rest).map(|r| (None, r));
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=9).contains(&digits) {
        return None;
    }
    let rest = t[digits..].strip_prefix(['.', ')'])?;
    let n = t[..digits].parse().ok()?;
    after(rest).map(|r| (Some(n), r))
}

/// Whether `line` starts a block a paragraph's next line cannot continue.
fn starts_block(line: &str) -> bool {
    let t = line.trim_start();
    fence(t).is_some()
        || heading(t).is_some()
        || rule(t)
        || t.starts_with('>')
        || list_marker(t).is_some()
}

/// The blocks `src` reads as, each with the bytes of it it covers: its
/// lines and the blank lines after it, the first from the start. At least
/// one, the blocks covering the whole source end to end.
fn parse_ranges(src: &str) -> Vec<(Range<usize>, Block)> {
    let lines = lines(src);
    let mut out: Vec<(Range<usize>, Block)> = Vec::new();
    let mut i = 0;
    while i < lines.len() && blank(lines[i].text) {
        i += 1;
    }
    while i < lines.len() {
        let start = if out.is_empty() { 0 } else { lines[i].start };
        let (block, mut next) = read_block(&lines, i);
        while next < lines.len() && blank(lines[next].text) {
            next += 1;
        }
        let end = lines.get(next).map_or(src.len(), |l| l.start);
        out.push((start..end, block));
        i = next;
    }
    if out.is_empty() {
        out.push((0..src.len(), Block::paragraph("")));
    }
    out
}

/// Reads the block starting at line `i`; returns it and the line after it.
fn read_block(lines: &[Line<'_>], i: usize) -> (Block, usize) {
    let line = lines[i].text;
    let indent = indent_of(line);
    let t = line.trim_start();
    if let Some((c, n, info)) = fence(t) {
        let mut body = Vec::new();
        let mut k = i + 1;
        while k < lines.len() {
            let l = lines[k].text.trim_start();
            if l.starts_with(&c.to_string().repeat(n)) && l.trim_end().chars().all(|x| x == c) {
                k += 1;
                return (code_block(info, &body), k);
            }
            body.push(lines[k].text);
            k += 1;
        }
        return (code_block(info, &body), k);
    }
    if let Some((level, text)) = heading(t) {
        return (inline_block(BlockKind::Heading(level), text), i + 1);
    }
    if rule(t) {
        return (Block::new(BlockKind::Rule, ""), i + 1);
    }
    if t.starts_with('>') {
        let mut text = String::new();
        let mut k = i;
        while k < lines.len() {
            let l = lines[k].text.trim_start();
            let Some(rest) = l.strip_prefix('>') else {
                break;
            };
            if k > i {
                text.push('\n');
            }
            text.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            k += 1;
        }
        return (inline_block(BlockKind::Quote, &text), k);
    }
    if let Some((number, rest)) = list_marker(t) {
        let depth = indent.div_ceil(4).min(BlockKind::MAX_DEPTH as usize) as u8;
        let (kind, rest) = match number {
            Some(start) => (BlockKind::Ordered { depth, start }, rest),
            None => match task(rest) {
                Some((checked, rest)) => (BlockKind::Task { depth, checked }, rest),
                None => (BlockKind::Bullet { depth }, rest),
            },
        };
        let (text, next) = continued(lines, i, rest);
        return (inline_block(kind, &text), next);
    }
    let (text, next) = continued(lines, i, t);
    (inline_block(BlockKind::Paragraph, &text), next)
}

/// A task item's check box at the start of `rest`, and the text after it.
fn task(rest: &str) -> Option<(bool, &str)> {
    let checked = if rest.starts_with("[ ]") {
        false
    } else if rest.starts_with("[x]") || rest.starts_with("[X]") {
        true
    } else {
        return None;
    };
    let after = &rest[3..];
    if after.is_empty() {
        return Some((checked, ""));
    }
    after
        .strip_prefix([' ', '\t'])
        .map(|r| (checked, r.trim_start_matches([' ', '\t'])))
}

/// `first`, the text of line `i`, with the lines after it that go on with
/// it; returns it and the line after them.
fn continued(lines: &[Line<'_>], i: usize, first: &str) -> (String, usize) {
    let mut text = first.to_owned();
    let mut k = i + 1;
    while k < lines.len() && !blank(lines[k].text) && !starts_block(lines[k].text) {
        text.push('\n');
        text.push_str(lines[k].text.trim_start());
        k += 1;
    }
    (text, k)
}

fn code_block(info: &str, body: &[&str]) -> Block {
    let language = info.split_whitespace().next().unwrap_or("").to_owned();
    Block::new(BlockKind::Code { language }, body.join("\n"))
}

fn inline_block(kind: BlockKind, src: &str) -> Block {
    let (text, marks) = parse_inline(src);
    let mut block = Block::new(kind, text);
    block.add_marks(marks);
    block
}

// ---------------------------------------------------------------------------
// Reading inline text.
// ---------------------------------------------------------------------------

/// A piece of inline text as it is read.
enum Piece {
    /// Text that reads as itself, with the marks over parts of it.
    Atom(String, Vec<MarkSpan>),
    /// A run of `*`, `_` or `~~` that may open or close emphasis.
    Delim {
        ch: char,
        count: usize,
        open: bool,
        close: bool,
        /// Which emphasis it opened and closed, outermost last.
        used_open: usize,
        used_close: usize,
        active: bool,
    },
}

fn is_punct(c: char) -> bool {
    c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace())
}

/// The text `src` reads as, and the marks over it.
pub(crate) fn parse_inline(src: &str) -> (String, Vec<MarkSpan>) {
    let mut pieces: Vec<Piece> = Vec::new();
    let mut plain = String::new();
    let flush = |plain: &mut String, pieces: &mut Vec<Piece>| {
        if !plain.is_empty() {
            pieces.push(Piece::Atom(std::mem::take(plain), Vec::new()));
        }
    };
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let c = src[i..].chars().next().expect("a char");
        match c {
            '\\' => {
                let next = src[i + 1..].chars().next();
                match next {
                    Some(n) if n.is_ascii_punctuation() => {
                        plain.push(n);
                        i += 1 + n.len_utf8();
                    }
                    _ => {
                        plain.push('\\');
                        i += 1;
                    }
                }
            }
            '`' => {
                let n = src[i..].bytes().take_while(|&b| b == b'`').count();
                match find_run(src, i + n, '`', n) {
                    Some(close) => {
                        let mut code = &src[i + n..close];
                        if code.len() >= 2
                            && code.starts_with(' ')
                            && code.ends_with(' ')
                            && !code.trim().is_empty()
                        {
                            code = &code[1..code.len() - 1];
                        }
                        flush(&mut plain, &mut pieces);
                        let len = code.len();
                        pieces.push(Piece::Atom(
                            code.to_owned(),
                            vec![MarkSpan::new(0..len, Mark::Code)],
                        ));
                        i = close + n;
                    }
                    None => {
                        plain.push_str(&src[i..i + n]);
                        i += n;
                    }
                }
            }
            '<' => match tag(src, i) {
                Some((inner, mark, end)) => {
                    flush(&mut plain, &mut pieces);
                    let (text, mut marks) = parse_inline(inner);
                    marks.push(MarkSpan::new(0..text.len(), mark));
                    pieces.push(Piece::Atom(text, marks));
                    i = end;
                }
                None => {
                    plain.push('<');
                    i += 1;
                }
            },
            '[' => match link(src, i) {
                Some((inner, href, end)) => {
                    flush(&mut plain, &mut pieces);
                    let (text, mut marks) = parse_inline(inner);
                    marks.push(MarkSpan::new(0..text.len(), Mark::Link(href.into())));
                    pieces.push(Piece::Atom(text, marks));
                    i = end;
                }
                None => {
                    plain.push('[');
                    i += 1;
                }
            },
            '*' | '_' | '~' => {
                let n = bytes[i..].iter().take_while(|&&b| b == c as u8).count();
                if c == '~' && n != 2 {
                    plain.push_str(&src[i..i + n]);
                    i += n;
                    continue;
                }
                let prev = src[..i].chars().next_back();
                let next = src[i + n..].chars().next();
                let ws = |c: Option<char>| c.is_none_or(char::is_whitespace);
                let punct = |c: Option<char>| c.is_some_and(is_punct);
                let left = !ws(next) && (!punct(next) || ws(prev) || punct(prev));
                let right = !ws(prev) && (!punct(prev) || ws(next) || punct(next));
                let (open, close) = if c == '_' {
                    (
                        left && (!right || punct(prev)),
                        right && (!left || punct(next)),
                    )
                } else {
                    (left, right)
                };
                flush(&mut plain, &mut pieces);
                pieces.push(Piece::Delim {
                    ch: c,
                    count: n,
                    open,
                    close,
                    used_open: 0,
                    used_close: 0,
                    active: true,
                });
                i += n;
            }
            _ => {
                plain.push(c);
                i += c.len_utf8();
            }
        }
    }
    flush(&mut plain, &mut pieces);
    let pairs = match_emphasis(&mut pieces);
    assemble(pieces, pairs)
}

/// Where the next run of exactly `n` `c`s after `from` starts.
fn find_run(src: &str, from: usize, c: char, n: usize) -> Option<usize> {
    let b = c as u8;
    let bytes = src.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        if bytes[i] == b {
            let run = bytes[i..].iter().take_while(|&&x| x == b).count();
            if run == n {
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

/// An underline or a color tag at `i`: what it holds, its mark and where it
/// ends.
fn tag(src: &str, i: usize) -> Option<(&str, Mark, usize)> {
    let rest = &src[i..];
    let (open_len, name, mark) = if rest.starts_with("<u>") {
        (3, "u", Mark::Underline)
    } else {
        let attrs = rest.strip_prefix("<span style=")?;
        let quote = attrs.chars().next().filter(|q| *q == '"' || *q == '\'')?;
        let body = &attrs[1..];
        let close = body.find(quote)?;
        let style = body[..close].trim();
        let value = style
            .strip_prefix("color:")?
            .trim()
            .trim_end_matches(';')
            .trim();
        let color = parse_hex(value)?;
        if !body[close + 1..].starts_with('>') {
            return None;
        }
        let len = "<span style=".len() + 1 + close + 1 + 1;
        (len, "span", Mark::Color(color))
    };
    let open = format!("<{name}");
    let close = format!("</{name}>");
    let mut depth = 1;
    let mut k = i + open_len;
    while k < src.len() {
        let r = &src[k..];
        if r.starts_with(&close) {
            depth -= 1;
            if depth == 0 {
                return Some((&src[i + open_len..k], mark, k + close.len()));
            }
            k += close.len();
        } else if r.starts_with(&open) {
            depth += 1;
            k += open.len();
        } else if let Some(escaped) = r.strip_prefix('\\') {
            k += 1 + escaped.chars().next().map_or(0, char::len_utf8);
        } else {
            k += r.chars().next().map_or(1, char::len_utf8);
        }
    }
    None
}

/// A link at `i`: its text, its href and where it ends.
fn link(src: &str, i: usize) -> Option<(&str, &str, usize)> {
    let bytes = src.as_bytes();
    let mut depth = 0;
    let mut k = i;
    let close = loop {
        match bytes.get(k)? {
            b'\\' => k += 2,
            b'[' => {
                depth += 1;
                k += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break k;
                }
                k += 1;
            }
            b'`' => {
                let n = bytes[k..].iter().take_while(|&&b| b == b'`').count();
                k = find_run(src, k + n, '`', n).map_or(k + n, |c| c + n);
            }
            _ => k += 1,
        }
    };
    let rest = src.get(close + 1..)?.strip_prefix('(')?;
    let start = close + 2;
    if let Some(angled) = rest.strip_prefix('<') {
        let end = angled.find('>')?;
        if !angled[end + 1..].starts_with(')') {
            return None;
        }
        return Some((&src[i + 1..close], &angled[..end], start + 1 + end + 2));
    }
    let end = rest.find([')', ' ', '\n'])?;
    if rest.as_bytes()[end] != b')' {
        return None;
    }
    Some((&src[i + 1..close], &rest[..end], start + end + 1))
}

/// Pairs emphasis delimiters, closers left to right with the nearest opener
/// before each; returns each pair and its mark.
fn match_emphasis(pieces: &mut [Piece]) -> Vec<(usize, usize, Mark)> {
    let mut pairs = Vec::new();
    let mut c = 0;
    while c < pieces.len() {
        let Piece::Delim {
            ch,
            close: true,
            active: true,
            ..
        } = pieces[c]
        else {
            c += 1;
            continue;
        };
        let left = |p: &Piece| match *p {
            Piece::Delim {
                count,
                used_open,
                used_close,
                ..
            } => count - used_open - used_close,
            Piece::Atom(..) => 0,
        };
        if left(&pieces[c]) == 0 {
            c += 1;
            continue;
        }
        let mut found = None;
        for o in (0..c).rev() {
            if let Piece::Delim {
                ch: och,
                open: true,
                active: true,
                close: oclose,
                count: ocount,
                ..
            } = pieces[o]
                && och == ch
                && left(&pieces[o]) > 0
            {
                // A run that both opens and closes pairs only when the
                // counts are not a multiple of three between them.
                let both = oclose || matches!(pieces[c], Piece::Delim { open: true, .. });
                let ccount = match pieces[c] {
                    Piece::Delim { count, .. } => count,
                    _ => 0,
                };
                if both && (ocount + ccount) % 3 == 0 && !(ocount % 3 == 0 && ccount % 3 == 0) {
                    continue;
                }
                found = Some(o);
                break;
            }
        }
        let Some(o) = found else {
            c += 1;
            continue;
        };
        let n = if ch == '~' || (left(&pieces[o]) >= 2 && left(&pieces[c]) >= 2) {
            2
        } else {
            1
        };
        if ch == '~' && (left(&pieces[o]) < 2 || left(&pieces[c]) < 2) {
            c += 1;
            continue;
        }
        let mark = match (ch, n) {
            ('~', _) => Mark::Strike,
            (_, 2) => Mark::Bold,
            _ => Mark::Italic,
        };
        if let Piece::Delim { used_open, .. } = &mut pieces[o] {
            *used_open += n;
        }
        if let Piece::Delim { used_close, .. } = &mut pieces[c] {
            *used_close += n;
        }
        for p in &mut pieces[o + 1..c] {
            if let Piece::Delim { active, .. } = p {
                *active = false;
            }
        }
        pairs.push((o, c, mark));
    }
    pairs
}

/// The text and marks of `pieces` once their emphasis is paired.
fn assemble(pieces: Vec<Piece>, pairs: Vec<(usize, usize, Mark)>) -> (String, Vec<MarkSpan>) {
    let mut text = String::new();
    let mut marks = Vec::new();
    // Where each piece's text starts and ends in the output.
    let mut at = Vec::with_capacity(pieces.len());
    for p in pieces {
        let start = text.len();
        match p {
            Piece::Atom(t, m) => {
                for s in m {
                    marks.push(MarkSpan::new(s.start + start..s.end + start, s.mark));
                }
                text.push_str(&t);
            }
            Piece::Delim {
                ch,
                count,
                used_open,
                used_close,
                ..
            } => {
                // An opener's spent part is its end, a closer's its start.
                for _ in 0..count - used_open - used_close {
                    text.push(ch);
                }
            }
        }
        at.push((start, text.len()));
    }
    for (o, c, mark) in pairs {
        let (from, to) = (at[o].1, at[c].0);
        if from < to {
            marks.push(MarkSpan::new(from..to, mark));
        }
    }
    (text, marks)
}

// ---------------------------------------------------------------------------
// The incremental source.
// ---------------------------------------------------------------------------

/// What an edit of a [`MarkdownSource`] did to the blocks it parses to:
/// `removed` blocks from `at` gave way to `blocks`.
#[derive(Debug, Clone, PartialEq)]
pub struct Reparse {
    pub at: usize,
    pub removed: usize,
    pub blocks: Vec<Block>,
}

/// A Markdown source kept as a piece of text for each block it parses to,
/// reparsed a block at a time as it is edited.
#[derive(Debug, Clone, Default)]
pub struct MarkdownSource {
    /// Each block's lines and the blank lines after it, in order; the first
    /// from the source's start.
    entries: Vec<String>,
    /// Each block's kind as last written or read.
    kinds: Vec<BlockKind>,
    /// The blocks the last edit parsed.
    reparsed: usize,
}

impl MarkdownSource {
    /// `src`, and the blocks it parses to.
    pub fn parse(src: &str) -> (MarkdownSource, Vec<Block>) {
        let ranges = parse_ranges(src);
        let entries = ranges
            .iter()
            .map(|(r, _)| src[r.clone()].to_owned())
            .collect();
        let kinds = ranges.iter().map(|(_, b)| b.kind.clone()).collect();
        let reparsed = ranges.len();
        let blocks = ranges.into_iter().map(|(_, b)| b).collect();
        (
            MarkdownSource {
                entries,
                kinds,
                reparsed,
            },
            blocks,
        )
    }

    /// The source `blocks` are written as.
    pub fn from_blocks(blocks: &[Block]) -> MarkdownSource {
        let numbers = list_numbers(blocks);
        MarkdownSource {
            entries: (0..blocks.len())
                .map(|i| entry(blocks, i, numbers[i]))
                .collect(),
            kinds: blocks.iter().map(|b| b.kind.clone()).collect(),
            reparsed: 0,
        }
    }

    /// The whole source.
    pub fn text(&self) -> String {
        self.entries.concat()
    }

    /// Its length in bytes.
    pub fn len(&self) -> usize {
        self.entries.iter().map(String::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.iter().all(String::is_empty)
    }

    /// How many blocks it parses to.
    pub fn block_count(&self) -> usize {
        self.entries.len()
    }

    /// The source of block `i`, with the blank lines after it.
    pub fn block_source(&self, i: usize) -> &str {
        &self.entries[i]
    }

    /// How many blocks the last edit parsed.
    pub fn reparsed(&self) -> usize {
        self.reparsed
    }

    /// The entry holding byte `at`, the last for the end.
    fn entry_at(&self, at: usize) -> usize {
        let mut start = 0;
        for (i, e) in self.entries.iter().enumerate() {
            if at < start + e.len() {
                return i;
            }
            start += e.len();
        }
        self.entries.len().saturating_sub(1)
    }

    fn entry_start(&self, i: usize) -> usize {
        self.entries[..i].iter().map(String::len).sum()
    }

    /// Replaces bytes `range` of the source with `text`, reparsing the
    /// blocks it touches; returns which blocks gave way to which.
    pub fn edit(&mut self, range: Range<usize>, text: &str) -> Reparse {
        if self.entries.is_empty() {
            let (fresh, blocks) = MarkdownSource::parse(text);
            *self = fresh;
            return Reparse {
                at: 0,
                removed: 0,
                blocks,
            };
        }
        let first = self.entry_at(range.start);
        let last = if range.is_empty() {
            first
        } else {
            self.entry_at(range.end - 1).max(first)
        };
        let from = first.saturating_sub(1);
        let base = self.entry_start(from);
        let mut src: String = self.entries[from..=last].concat();
        src.replace_range(range.start - base..range.end - base, text);
        let mut to = last;
        let mut parsed = 0;
        let ranges = loop {
            let Some(next) = self.entries.get(to + 1) else {
                let ranges = parse_ranges(&src);
                parsed += ranges.len();
                break ranges;
            };
            // Read on into the next block: where a block of the new text
            // starts where the next one did, the old parse holds after it.
            let len = src.len();
            src.push_str(next);
            let ranges = parse_ranges(&src);
            parsed += ranges.len();
            if let Some(k) = ranges.iter().position(|(r, _)| r.start == len) {
                src.truncate(len);
                break ranges.into_iter().take(k).collect();
            }
            to += 1;
        };
        self.reparsed = parsed;
        let mut entries = Vec::with_capacity(ranges.len());
        let mut blocks = Vec::with_capacity(ranges.len());
        for (r, b) in ranges {
            entries.push(src[r].to_owned());
            blocks.push(b);
        }
        if entries.is_empty() {
            entries.push(src.clone());
            blocks.push(Block::paragraph(""));
        }
        self.entries.splice(from..=to, entries);
        self.kinds
            .splice(from..=to, blocks.iter().map(|b| b.kind.clone()));
        Reparse {
            at: from,
            removed: to - from + 1,
            blocks,
        }
    }

    /// Writes again the blocks a change to the document they are written
    /// from replaced, `splice` saying which: those it put in, the one before
    /// them, whose break after may change, and the list items after them,
    /// whose numbers may.
    pub fn replace(&mut self, blocks: &[Block], splice: Splice) {
        let Splice {
            at,
            removed,
            inserted,
        } = splice;
        let at = at.min(self.entries.len());
        let removed = removed.min(self.entries.len() - at);
        let end = (at + inserted).min(blocks.len());
        let kinds: Vec<BlockKind> = blocks[at..end].iter().map(|b| b.kind.clone()).collect();
        // An edit within blocks that keeps what kind each is leaves their
        // neighbours as they were written.
        let same = removed == kinds.len() && self.kinds[at..at + removed] == kinds[..];
        // The list items after them, whose numbers may change, up to the
        // first block past the list.
        let mut tail = end;
        if !same {
            let room = self.entries.len() - removed + kinds.len();
            while tail < blocks.len() && tail < room && blocks[tail].kind.is_list() {
                tail += 1;
            }
        }
        let from = if same { at } else { at.saturating_sub(1) };
        let numbers = numbers_over(blocks, from..tail);
        let number = |i: usize| numbers[i - from];
        let fresh: Vec<String> = (at..end).map(|i| entry(blocks, i, number(i))).collect();
        self.entries.splice(at..at + removed, fresh);
        self.kinds.splice(at..at + removed, kinds);
        if same {
            return;
        }
        if at > 0 && at - 1 < blocks.len() {
            self.entries[at - 1] = entry(blocks, at - 1, number(at - 1));
        }
        // Only a numbered item writes its number: the rest are as they were.
        for (k, e) in self.entries.iter_mut().enumerate().take(tail).skip(end) {
            if matches!(blocks[k].kind, BlockKind::Ordered { .. }) {
                *e = entry(blocks, k, number(k));
            }
        }
    }

    /// Rewrites block `i`'s entry, and its neighbours as [`replace`] does
    /// when its kind changed.
    ///
    /// [`replace`]: Self::replace
    pub fn rewrite(&mut self, blocks: &[Block], i: usize) {
        self.replace(
            blocks,
            Splice {
                at: i,
                removed: 1,
                inserted: 1,
            },
        );
    }
}
