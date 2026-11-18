//! The lexer the C-like languages share, driven by a table a language
//! fills in: its comments, its strings and their escapes, its reserved
//! words, and the few switches — lifetimes, macros, attributes, regular
//! expression literals, template strings, JSX tags — that set one family
//! member apart from another.
//!
//! A line is lexed in one pass over its bytes, writing into the token list
//! the editor hands in and allocating nothing. What reaches past a line —
//! a block comment and its depth, a string that runs on, a raw string's
//! closing, the template holes a line is inside — is the state it ends in,
//! a few bits wide so another language can carry it embedded in its own.
//!
//! A name is classed as a reader would from what is around it on the line:
//! a call, a declaration's name, a member, a path segment, a type by its
//! capital, a constant by its shout.

use std::sync::OnceLock;

use super::words::Words;
use crate::highlight::{Token, TokenKind};

/// What sets a family member apart: bits of [`Spec::flags`].
pub(crate) mod flag {
    /// `'x'` is a character.
    pub const SQ_CHAR: u32 = 1 << 0;
    /// `'…'` is a string.
    pub const SQ_STR: u32 = 1 << 1;
    /// `"""…"""` (and `'''…'''` with [`SQ_STR`]) run over lines.
    pub const TRIPLE: u32 = 1 << 2;
    /// A `"…"` string runs on over lines.
    pub const DQ_MULTILINE: u32 = 1 << 3;
    /// `` `…` `` is a raw string over lines.
    pub const BACKTICK_RAW: u32 = 1 << 4;
    /// `` `…` `` is a quoted name.
    pub const BACKTICK_IDENT: u32 = 1 << 5;
    /// `` `…${x}…` `` is a template string over lines.
    pub const TEMPLATE: u32 = 1 << 6;
    /// `r"…"`, `r#"…"#`: raw strings with hashes.
    pub const RUST_RAW: u32 = 1 << 7;
    /// `R"d(…)d"`: raw strings with a delimiter.
    pub const CPP_RAW: u32 = 1 << 8;
    /// `'a`: a lifetime or label.
    pub const LIFETIME: u32 = 1 << 9;
    /// `name!`: a macro call.
    pub const MACRO_BANG: u32 = 1 << 10;
    /// `#[…]`, `#![…]`: attributes.
    pub const HASH_ATTR: u32 = 1 << 11;
    /// `#directive` opening a line: the preprocessor.
    pub const PREPROC: u32 = 1 << 12;
    /// `#word` anywhere: a compiler directive.
    pub const HASH_WORD: u32 = 1 << 13;
    /// `@name`: an attribute, annotation or decorator.
    pub const AT_ATTR: u32 = 1 << 14;
    /// `[[…]]`: attributes.
    pub const BRACKET_ATTR: u32 = 1 << 15;
    /// A capitalized name is a type, a shouted one a constant.
    pub const UPPER_TYPES: u32 = 1 << 16;
    /// `$` goes in names.
    pub const DOLLAR_IDENT: u32 = 1 << 17;
    /// `/…/` is a regular expression where a value can start.
    pub const REGEX: u32 = 1 << 18;
    /// `<Tag …>` is a JSX tag where a value can start.
    pub const JSX_TAGS: u32 = 1 << 19;
    /// A string before `:` is a key.
    pub const KEY_STRINGS: u32 = 1 << 20;
    /// Reserved words in any case.
    pub const NO_CASE: u32 = 1 << 21;
    /// `$name` and `${…}` in a string.
    pub const DOLLAR_INTERP: u32 = 1 << 22;
    /// `\(…)` in a string.
    pub const PAREN_INTERP: u32 = 1 << 23;
    /// A quote doubled in a string is the quote.
    pub const DOUBLED_QUOTE: u32 = 1 << 24;
    /// `"…"` is a quoted name.
    pub const DQ_IDENT: u32 = 1 << 25;
    /// String prefixes in any case, `f` among them interpolating.
    pub const PY_PREFIX: u32 = 1 << 26;
    /// `'` separates the digits of a number.
    pub const DIGIT_QUOTE: u32 = 1 << 27;
    /// `'…'` runs on over lines.
    pub const SQ_MULTILINE: u32 = 1 << 28;
    /// `-` goes in names.
    pub const DASH_IDENT: u32 = 1 << 29;
    /// A backslash in a string is itself.
    pub const NO_ESCAPE: u32 = 1 << 30;
}

/// A family member's table.
#[derive(Clone, Copy)]
pub(crate) struct Spec {
    /// What line comments start with.
    pub line: &'static [&'static str],
    /// What documentation line comments start with.
    pub doc_line: &'static [&'static str],
    /// A block comment's open and close.
    pub block: Option<(&'static str, &'static str)>,
    /// What documentation block comments open with.
    pub doc_block: &'static [&'static str],
    /// Whether block comments nest.
    pub nest: bool,
    pub keywords: &'static [&'static str],
    /// More keywords: a dialect's over its base's.
    pub extra: &'static [&'static str],
    /// The words that name values: `true`, `null`, `self`.
    pub builtins: &'static [&'static str],
    /// The built-in type names.
    pub types: &'static [&'static str],
    /// The keywords whose next name is a function's.
    pub decl_fn: &'static [&'static str],
    /// The keywords whose next name is a type's.
    pub decl_type: &'static [&'static str],
    /// The letters a string's quote may come after.
    pub prefixes: &'static [&'static str],
    pub flags: u32,
    /// Which of [`TABLES`] holds its words: one per table of words.
    pub slot: usize,
}

/// The words of each table, built the first time a line of it is lexed.
static TABLES: [OnceLock<Tables>; 32] = [const { OnceLock::new() }; 32];

/// What a table builds once: its words, and the bytes a comment can open
/// with.
pub(crate) struct Tables {
    words: Words,
    /// Bit `c` set: a comment may open with ASCII byte `c`.
    comment_first: u128,
}

impl Spec {
    /// A table with nothing in it, to fill in.
    pub const BASE: Spec = Spec {
        line: &[],
        doc_line: &[],
        block: None,
        doc_block: &[],
        nest: false,
        keywords: &[],
        extra: &[],
        builtins: &[],
        types: &[],
        decl_fn: &[],
        decl_type: &[],
        prefixes: &[],
        flags: 0,
        slot: 31,
    };

    #[inline]
    fn has(&self, f: u32) -> bool {
        self.flags & f != 0
    }

    fn tables(&self) -> &Tables {
        TABLES[self.slot.min(31)].get_or_init(|| {
            let words = Words::new(
                &[
                    (self.keywords, TokenKind::Keyword),
                    (self.extra, TokenKind::Keyword),
                    (self.builtins, TokenKind::Builtin),
                    (self.types, TokenKind::Type),
                ],
                self.has(flag::NO_CASE),
            );
            let openers = self
                .line
                .iter()
                .chain(self.doc_line)
                .chain(self.block.iter().map(|(open, _)| open));
            let comment_first = openers
                .filter_map(|o| o.bytes().next())
                .filter(|b| b.is_ascii())
                .fold(0u128, |m, b| m | (1 << b));
            Tables {
                words,
                comment_first,
            }
        })
    }
}

// The state: a mode in the low bits, its payload, and the template holes
// open around it.
const CODE: u32 = 0;
const BLOCK: u32 = 1;
const DOC_BLOCK: u32 = 2;
const STR: u32 = 3;
const RAW: u32 = 4;
const CPP_RAW: u32 = 5;
const TEMPLATE: u32 = 6;
const JSX_TAG: u32 = 7;

// A string's payload: its quote, and whether it is raw or interpolates.
const Q_DQ: u32 = 0;
const Q_SQ: u32 = 1;
const Q_TDQ: u32 = 2;
const Q_TSQ: u32 = 3;
const Q_BACKTICK: u32 = 4;
const S_RAW: u32 = 8;
const S_INTERP: u32 = 16;

/// The template holes a position is inside, innermost last: up to three,
/// each with the braces open in it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Holes(u32);

impl Holes {
    fn count(self) -> u32 {
        self.0 & 3
    }

    fn depth(self) -> u32 {
        match self.count() {
            0 => 0,
            n => (self.0 >> (2 + 3 * (n - 1))) & 7,
        }
    }

    fn set_depth(&mut self, d: u32) {
        if let n @ 1.. = self.count() {
            let shift = 2 + 3 * (n - 1);
            self.0 = (self.0 & !(7 << shift)) | (d.min(7) << shift);
        }
    }

    fn push(&mut self) {
        let n = self.count();
        if n < 3 {
            self.0 = (self.0 & !(7 << (2 + 3 * n))) & !3 | (n + 1);
        }
    }

    fn pop(&mut self) {
        let n = self.count();
        if n > 0 {
            let shift = 2 + 3 * (n - 1);
            self.0 = (self.0 & !(7 << shift)) & !3 | (n - 1);
        }
    }
}

/// What came last that was not space: what a `/` or a `<` after it is,
/// and what a name after it is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prev {
    /// Nothing yet on the line.
    Start,
    /// A name.
    Name,
    /// A literal, a closing bracket, a word naming a value.
    Value,
    /// An operator, an opening bracket, a separator, a keyword: a value
    /// can start next.
    Open,
    /// A `.`: a member is next.
    Dot,
    /// A keyword declaring a function.
    Fn,
    /// A keyword declaring a type.
    Type,
}

/// The tokens being written: what is covered so far, runs of one kind
/// merged.
pub(crate) struct Out<'o> {
    pub v: &'o mut Vec<Token>,
    pub at: usize,
}

impl Out<'_> {
    /// Covers up to `end` with `kind`.
    #[inline]
    pub fn to(&mut self, end: usize, kind: TokenKind) {
        if end <= self.at {
            return;
        }
        let len = (end - self.at) as u32;
        match self.v.last_mut() {
            Some(t) if t.kind == kind => t.len += len,
            _ => self.v.push(Token { len, kind }),
        }
        self.at = end;
    }

    /// Makes everything from `start` on one token of `kind`.
    pub fn retag(&mut self, start: usize, kind: TokenKind) {
        let mut at = self.at;
        while let Some(t) = self.v.last_mut() {
            let from = at - t.len as usize;
            if from >= start {
                at = from;
                self.v.pop();
            } else {
                if at > start {
                    t.len -= (at - start) as u32;
                }
                break;
            }
        }
        let end = self.at;
        self.at = start.min(at);
        self.to(end, kind);
    }
}

/// The length of the UTF-8 character lead byte `b` starts.
#[inline]
pub(crate) fn utf8_len(b: u8) -> usize {
    match b {
        0..0x80 => 1,
        0xc0..0xe0 => 2,
        0xe0..0xf0 => 3,
        0xf0.. => 4,
        _ => 1,
    }
}

/// The end of the escape whose backslash is at `i`.
pub(crate) fn escape_end(b: &[u8], i: usize, end: usize) -> usize {
    let j = i + 1;
    if j >= end {
        return end;
    }
    let hex = |from: usize, most: usize| {
        from + b[from..end]
            .iter()
            .take(most)
            .take_while(|c| c.is_ascii_hexdigit())
            .count()
    };
    match b[j] {
        b'x' => hex(j + 1, 2),
        b'u' if b.get(j + 1) == Some(&b'{') => {
            let e = hex(j + 2, 8);
            (e + usize::from(e < end && b[e] == b'}')).min(end)
        }
        b'u' => hex(j + 1, 4),
        b'U' => hex(j + 1, 8),
        b'0'..=b'7' => {
            j + 1
                + b[j + 1..end]
                    .iter()
                    .take(2)
                    .take_while(|c| (b'0'..=b'7').contains(c))
                    .count()
        }
        c => (j + utf8_len(c)).min(end),
    }
}

/// A line being lexed.
struct Lx<'a, 'o> {
    s: &'a Spec,
    w: &'a Words,
    comment_first: u128,
    b: &'a [u8],
    /// Where lexing stops: the line's end, or a hole's.
    end: usize,
    i: usize,
    o: Out<'o>,
    prev: Prev,
    holes: Holes,
    /// Where the string being lexed starts.
    str_start: usize,
}

/// Lexes `line` as `spec`'s language from `state` into `out`; returns the
/// state its end is in.
pub(crate) fn lex(spec: &Spec, state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut l = Lx {
        s: spec,
        w: &spec.tables().words,
        comment_first: spec.tables().comment_first,
        b,
        end: b.len(),
        i: 0,
        o: Out { v: out, at: 0 },
        prev: Prev::Start,
        holes: Holes((state >> 11) & 0x7ff),
        str_start: 0,
    };
    let payload = (state >> 3) & 0xff;
    let resumed = match state & 7 {
        BLOCK => l.block(payload, false),
        DOC_BLOCK => l.block(payload, true),
        STR => l.string_body(payload),
        RAW => l.raw_body(payload),
        CPP_RAW => l.cpp_raw_body(payload),
        TEMPLATE => l.template_body(),
        JSX_TAG => l.jsx_attrs(),
        _ => None,
    };
    if let Some(state) = resumed {
        return state;
    }
    l.code()
}

/// The 8-bit hash of a C++ raw string's delimiter.
fn delim_hash(d: &[u8]) -> u32 {
    d.iter()
        .fold(0x55u32, |h, &c| (h.wrapping_mul(31) + u32::from(c)) & 0xff)
}

impl Lx<'_, '_> {
    #[inline]
    fn at(&self, s: &str) -> bool {
        self.b[self.i..self.end].starts_with(s.as_bytes())
    }

    #[inline]
    fn peek(&self, k: usize) -> u8 {
        let j = self.i + k;
        if j < self.end { self.b[j] } else { 0 }
    }

    #[inline]
    fn emit(&mut self, end: usize, kind: TokenKind) {
        self.o.to(end, kind);
        self.i = end;
    }

    /// The state for `mode` with `payload` here.
    #[inline]
    fn state(&self, mode: u32, payload: u32) -> u32 {
        mode | (payload.min(0xff) << 3) | (self.holes.0 << 11)
    }

    #[inline]
    fn ident_start(&self, c: u8) -> bool {
        c.is_ascii_alphabetic()
            || c == b'_'
            || c >= 0x80
            || (c == b'$' && self.s.has(flag::DOLLAR_IDENT))
    }

    #[inline]
    fn ident_char(&self, c: u8) -> bool {
        c.is_ascii_alphanumeric()
            || c == b'_'
            || c >= 0x80
            || (c == b'$' && self.s.has(flag::DOLLAR_IDENT))
            || (c == b'-' && self.s.has(flag::DASH_IDENT))
    }

    /// The end of the name starting at `i`.
    fn ident_end(&self, mut i: usize) -> usize {
        while i < self.end && self.ident_char(self.b[i]) {
            i += 1;
        }
        // A dash only inside a name.
        while i > 0 && self.b[i - 1] == b'-' {
            i -= 1;
        }
        i
    }

    /// The first byte at or after `i` that is not a space, and the one
    /// after it.
    fn next_sig(&self, mut i: usize) -> (u8, u8) {
        while i < self.end && matches!(self.b[i], b' ' | b'\t') {
            i += 1;
        }
        let at = |k: usize| if k < self.end { self.b[k] } else { 0 };
        (at(i), at(i + 1))
    }

    /// Lexes code to the end; returns the state there.
    fn code(&mut self) -> u32 {
        while self.i < self.end {
            let c = self.b[self.i];
            if matches!(c, b' ' | b'\t' | b'\r' | b'\x0c') {
                let mut j = self.i + 1;
                while j < self.end && matches!(self.b[j], b' ' | b'\t' | b'\r' | b'\x0c') {
                    j += 1;
                }
                self.emit(j, TokenKind::Text);
                continue;
            }
            match self.comment() {
                Some(Some(state)) => return state,
                Some(None) => continue,
                None => {}
            }
            if let Some(state) = self.token(c) {
                return state;
            }
        }
        self.state(CODE, 0)
    }

    /// A comment at the cursor: `Some(Some(state))` when it runs past the
    /// line, `Some(None)` when it ended, `None` when there is none.
    fn comment(&mut self) -> Option<Option<u32>> {
        let c = self.b[self.i];
        if c >= 0x80 || self.comment_first & (1 << c) == 0 {
            return None;
        }
        let s = self.s;
        if let Some((open, close)) = s.block
            && self.at(open)
        {
            let doc = s.doc_block.iter().any(|d| self.at(d))
                && !self.b[self.i + open.len()..self.end].starts_with(close.as_bytes());
            self.i += open.len();
            return Some(self.block(1, doc));
        }
        for p in s.doc_line {
            if self.at(p) {
                // `////` is a plain comment.
                let last = p.as_bytes()[p.len() - 1];
                let kind = if p.len() >= 3 && self.peek(p.len()) == last && last == b'/' {
                    TokenKind::Comment
                } else {
                    TokenKind::DocComment
                };
                self.emit(self.end, kind);
                return Some(None);
            }
        }
        for p in s.line {
            if self.at(p) {
                self.emit(self.end, TokenKind::Comment);
                return Some(None);
            }
        }
        None
    }

    /// The rest of a block comment `depth` deep.
    fn block(&mut self, mut depth: u32, doc: bool) -> Option<u32> {
        let (open, close) = self.s.block?;
        let kind = if doc {
            TokenKind::DocComment
        } else {
            TokenKind::Comment
        };
        let depth_start = depth.max(1);
        depth = depth_start;
        while self.i < self.end {
            if self.s.nest && self.at(open) {
                depth += 1;
                self.i += open.len();
            } else if self.at(close) {
                self.i += close.len();
                depth -= 1;
                if depth == 0 {
                    let i = self.i;
                    self.emit(i, kind);
                    return None;
                }
            } else {
                self.i += 1;
            }
        }
        self.emit(self.end, kind);
        Some(self.state(if doc { DOC_BLOCK } else { BLOCK }, depth))
    }

    /// One token at the cursor, which is not space or a comment; a state
    /// when the line ends inside it.
    fn token(&mut self, c: u8) -> Option<u32> {
        let s = self.s;
        self.str_start = self.i;
        match c {
            b'"' => {
                if s.has(flag::DQ_IDENT) {
                    return self.quoted_name(b'"');
                }
                let q = if s.has(flag::TRIPLE) && self.at("\"\"\"") {
                    Q_TDQ
                } else {
                    Q_DQ
                };
                let interp = if s.has(flag::DOLLAR_INTERP | flag::PAREN_INTERP) {
                    S_INTERP
                } else {
                    0
                };
                return self.string(self.i, q | interp);
            }
            b'\'' => {
                if s.has(flag::LIFETIME) && self.ident_start(self.peek(1)) && self.peek(2) != b'\''
                {
                    // `'a`, unless it is `'a'`.
                    let e = self.ident_end(self.i + 1);
                    if e >= self.end || self.b[e] != b'\'' {
                        self.emit(e, TokenKind::Label);
                        self.prev = Prev::Name;
                        return None;
                    }
                }
                if s.has(flag::SQ_STR) {
                    let q = if s.has(flag::TRIPLE) && self.at("'''") {
                        Q_TSQ
                    } else {
                        Q_SQ
                    };
                    let interp = if s.has(flag::DOLLAR_INTERP) {
                        S_INTERP
                    } else {
                        0
                    };
                    return self.string(self.i, q | interp);
                }
                if s.has(flag::SQ_CHAR) {
                    self.char_lit();
                    return None;
                }
            }
            b'`' => {
                if s.has(flag::TEMPLATE) {
                    self.emit(self.i + 1, TokenKind::String);
                    return self.template_body();
                }
                if s.has(flag::BACKTICK_RAW) {
                    return self.string(self.i, Q_BACKTICK | S_RAW);
                }
                if s.has(flag::BACKTICK_IDENT) {
                    return self.quoted_name(b'`');
                }
            }
            b'0'..=b'9' => {
                self.number();
                return None;
            }
            b'.' if self.peek(1).is_ascii_digit() && self.prev != Prev::Name => {
                self.number();
                return None;
            }
            b'#' => {
                if let Some(state) = self.hash() {
                    return state;
                }
            }
            b'@' if s.has(flag::AT_ATTR) && self.ident_start(self.peek(1)) => {
                let mut e = self.ident_end(self.i + 1);
                while e + 1 < self.end && self.b[e] == b'.' && self.ident_start(self.b[e + 1]) {
                    e = self.ident_end(e + 1);
                }
                self.emit(e, TokenKind::Attribute);
                self.prev = Prev::Open;
                return None;
            }
            b'[' if s.has(flag::BRACKET_ATTR) && self.peek(1) == b'[' => {
                let mut j = self.i + 2;
                while j + 1 < self.end && !(self.b[j] == b']' && self.b[j + 1] == b']') {
                    j += 1;
                }
                let e = (j + 2).min(self.end);
                self.emit(e, TokenKind::Attribute);
                self.prev = Prev::Open;
                return None;
            }
            b'/' if s.has(flag::REGEX) && matches!(self.prev, Prev::Start | Prev::Open) => {
                if self.regex() {
                    return None;
                }
            }
            b'<' if s.has(flag::JSX_TAGS) && self.jsx_starts() => {
                return self.jsx_open();
            }
            _ => {}
        }
        if self.ident_start(c) {
            return self.name();
        }
        let (kind, prev) = match c {
            b'(' | b'[' => (TokenKind::Bracket, Prev::Open),
            b'{' => {
                if self.holes.count() > 0 {
                    self.holes.set_depth(self.holes.depth() + 1);
                }
                (TokenKind::Bracket, Prev::Open)
            }
            b'}' => {
                if self.holes.count() > 0 {
                    if self.holes.depth() == 0 {
                        // A template's hole closes: its text goes on.
                        self.holes.pop();
                        self.emit(self.i + 1, TokenKind::Escape);
                        return self.template_body();
                    }
                    self.holes.set_depth(self.holes.depth() - 1);
                }
                (TokenKind::Bracket, Prev::Value)
            }
            b')' | b']' => (TokenKind::Bracket, Prev::Value),
            b',' | b';' | b':' => (TokenKind::Punctuation, Prev::Open),
            b'.' => {
                if self.peek(1) == b'.' {
                    (TokenKind::Punctuation, Prev::Open)
                } else {
                    (TokenKind::Punctuation, Prev::Dot)
                }
            }
            b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'<' | b'>' | b'!' | b'&' | b'|' | b'^'
            | b'~' | b'?' => (TokenKind::Operator, Prev::Open),
            _ => (TokenKind::Text, self.prev),
        };
        let len = if kind == TokenKind::Punctuation && c == b'.' && self.peek(1) == b'.' {
            if self.peek(2) == b'.' { 3 } else { 2 }
        } else {
            utf8_len(c)
        };
        self.emit((self.i + len).min(self.end), kind);
        self.prev = prev;
        None
    }

    /// `#` at the cursor: an attribute, a directive, or nothing.
    fn hash(&mut self) -> Option<Option<u32>> {
        let s = self.s;
        if s.has(flag::HASH_ATTR) && (self.peek(1) == b'[' || self.at("#![")) {
            // Its brackets, nested, to their close on this line.
            let mut j = self.i + 1;
            let mut depth = 0;
            while j < self.end {
                match self.b[j] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        if depth == 0 {
                            j += 1;
                            break;
                        }
                    }
                    b'"' => {
                        j += 1;
                        while j < self.end && self.b[j] != b'"' {
                            j += if self.b[j] == b'\\' { 2 } else { 1 };
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            self.emit(j.min(self.end), TokenKind::Attribute);
            self.prev = Prev::Open;
            return Some(None);
        }
        let line_start = self.b[..self.i].iter().all(|c| matches!(c, b' ' | b'\t'));
        if s.has(flag::PREPROC) && line_start {
            let mut j = self.i + 1;
            while j < self.end && matches!(self.b[j], b' ' | b'\t') {
                j += 1;
            }
            let e = self.ident_end(j);
            let word = &self.b[j..e];
            self.emit(e, TokenKind::Macro);
            if word == b"include" || word == b"import" {
                let (n, _) = self.next_sig(e);
                if n == b'<' {
                    let close = self.b[e..self.end]
                        .iter()
                        .position(|&c| c == b'>')
                        .map_or(self.end, |p| e + p + 1);
                    let start = self.b[e..close]
                        .iter()
                        .position(|&c| c == b'<')
                        .map_or(e, |p| e + p);
                    self.emit(start, TokenKind::Text);
                    self.emit(close, TokenKind::String);
                }
            }
            self.prev = Prev::Open;
            return Some(None);
        }
        if s.has(flag::HASH_WORD) && self.ident_start(self.peek(1)) {
            let e = self.ident_end(self.i + 1);
            self.emit(e, TokenKind::Macro);
            self.prev = Prev::Open;
            return Some(None);
        }
        None
    }

    /// A name at the cursor: a reserved word, a prefixed string, or a name
    /// classed by what is around it.
    fn name(&mut self) -> Option<u32> {
        let start = self.i;
        let e = self.ident_end(start);
        let e = if e == start {
            start + utf8_len(self.b[start])
        } else {
            e
        };
        let word = &self.b[start..e];
        let next = if e < self.end { self.b[e] } else { 0 };
        // A string's prefix.
        if (next == b'"' || next == b'\'') && !self.s.prefixes.is_empty() {
            if let Some(state) = self.prefixed(start, e, next) {
                return state;
            }
        } else if next == b'#' && self.s.has(flag::RUST_RAW) && (word == b"r" || word == b"br") {
            let mut j = e;
            while j < self.end && self.b[j] == b'#' {
                j += 1;
            }
            if j < self.end && self.b[j] == b'"' {
                let hashes = (j - e) as u32;
                self.emit(j + 1, TokenKind::String);
                return self.raw_body(hashes);
            }
            // `r#name`: a raw name.
            if word == b"r" && j == e + 1 && j < self.end && self.ident_start(self.b[j]) {
                let e2 = self.ident_end(j);
                self.emit(e2, TokenKind::Variable);
                self.prev = Prev::Name;
                return None;
            }
        }
        if let Some(kind) = self.w.get(word) {
            self.emit(e, kind);
            self.prev = match kind {
                TokenKind::Keyword if self.s.decl_fn.iter().any(|w| w.as_bytes() == word) => {
                    Prev::Fn
                }
                TokenKind::Keyword if self.s.decl_type.iter().any(|w| w.as_bytes() == word) => {
                    Prev::Type
                }
                TokenKind::Keyword => Prev::Open,
                TokenKind::Type => Prev::Name,
                _ => Prev::Value,
            };
            return None;
        }
        let kind = self.classify(word, e);
        let mut end = e;
        if kind == TokenKind::Macro && next == b'!' {
            end += 1;
        }
        self.emit(end, kind);
        self.prev = Prev::Name;
        None
    }

    /// What name `word`, ending at `e`, is.
    fn classify(&self, word: &[u8], e: usize) -> TokenKind {
        match self.prev {
            Prev::Fn => return TokenKind::Function,
            Prev::Type => return TokenKind::Type,
            _ => {}
        }
        let (n, n2) = self.next_sig(e);
        let adjacent = e < self.end && self.b[e] == n;
        if self.s.has(flag::MACRO_BANG) && adjacent && n == b'!' && n2 != b'=' {
            return TokenKind::Macro;
        }
        let upper = word[0].is_ascii_uppercase();
        let shout = word.len() > 1
            && word
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
            && word.iter().any(u8::is_ascii_uppercase);
        let types = self.s.has(flag::UPPER_TYPES);
        if n == b'(' {
            return if upper && types && !shout {
                TokenKind::Type
            } else {
                TokenKind::Function
            };
        }
        if self.prev == Prev::Dot {
            return TokenKind::Property;
        }
        if n == b':' && n2 == b':' {
            return if upper && types {
                TokenKind::Type
            } else {
                TokenKind::Namespace
            };
        }
        if types && shout {
            return TokenKind::Constant;
        }
        if types && upper {
            return TokenKind::Type;
        }
        TokenKind::Variable
    }

    /// A string after prefix `start..e`, its quote `q` at `e`: `None` when
    /// the name is no prefix of the language's.
    fn prefixed(&mut self, start: usize, e: usize, q: u8) -> Option<Option<u32>> {
        let word = &self.b[start..e];
        let any_case = self.s.has(flag::PY_PREFIX);
        let known = self.s.prefixes.iter().any(|p| {
            if any_case {
                p.as_bytes().eq_ignore_ascii_case(word)
            } else {
                p.as_bytes() == word
            }
        });
        if !known {
            return None;
        }
        self.str_start = start;
        let has = |c: u8| word.iter().any(|w| w.eq_ignore_ascii_case(&c));
        if self.s.has(flag::CPP_RAW) && word.last() == Some(&b'R') && q == b'"' {
            // `R"delim(`.
            let open = self.b[e + 1..self.end]
                .iter()
                .take(17)
                .position(|&c| c == b'(');
            if let Some(p) = open {
                let delim = &self.b[e + 1..e + 1 + p];
                let h = delim_hash(delim);
                self.emit(e + 2 + p, TokenKind::String);
                return Some(self.cpp_raw_body(h));
            }
        }
        if self.s.has(flag::RUST_RAW) && has(b'r') {
            self.emit(e + 1, TokenKind::String);
            return Some(self.raw_body(0));
        }
        if q == b'\'' && !self.s.has(flag::SQ_STR) {
            // `b'x'`.
            self.i = e;
            self.o.to(e, TokenKind::Char);
            self.char_lit();
            return Some(None);
        }
        let triple = self.s.has(flag::TRIPLE) && {
            let three: &[u8] = if q == b'"' { b"\"\"\"" } else { b"'''" };
            self.b[e..self.end].starts_with(three)
        };
        let mut kind = match (q, triple) {
            (b'"', false) => Q_DQ,
            (b'"', true) => Q_TDQ,
            (_, false) => Q_SQ,
            (_, true) => Q_TSQ,
        };
        if any_case && has(b'r') {
            kind |= S_RAW;
        }
        if any_case && has(b'f') {
            kind |= S_INTERP;
        }
        self.o.to(e, TokenKind::String);
        Some(self.string(e, kind))
    }

    /// A string whose quote is at `at`, of `kind`.
    fn string(&mut self, at: usize, kind: u32) -> Option<u32> {
        let q = kind & 7;
        let open = if q == Q_TDQ || q == Q_TSQ { 3 } else { 1 };
        self.emit(at + open, TokenKind::String);
        self.string_body(kind)
    }

    /// The rest of a string of `kind`; a state when it runs past the line.
    fn string_body(&mut self, kind: u32) -> Option<u32> {
        let q = kind & 7;
        let (quote, triple) = match q {
            Q_DQ => (b'"', false),
            Q_SQ => (b'\'', false),
            Q_TDQ => (b'"', true),
            Q_TSQ => (b'\'', true),
            _ => (b'`', false),
        };
        let raw = kind & S_RAW != 0 || self.s.has(flag::NO_ESCAPE);
        let interp = kind & S_INTERP != 0;
        let doubled = self.s.has(flag::DOUBLED_QUOTE);
        let key = self.s.has(flag::KEY_STRINGS);
        let mut i = self.i;
        while i < self.end {
            let c = self.b[i];
            if c == quote {
                if doubled && !triple && i + 1 < self.end && self.b[i + 1] == quote {
                    self.emit(i, TokenKind::String);
                    self.emit(i + 2, TokenKind::Escape);
                    i += 2;
                    continue;
                }
                let close = if triple {
                    self.b[i..self.end].starts_with(&[quote, quote, quote])
                } else {
                    true
                };
                if close {
                    let e = i + if triple { 3 } else { 1 };
                    let (n, _) = self.next_sig(e);
                    self.emit(e, TokenKind::String);
                    if key && n == b':' {
                        // A key: the whole string, quotes with it.
                        self.o.retag(self.str_start, TokenKind::Property);
                    }
                    self.prev = Prev::Value;
                    return None;
                }
                i += 1;
                continue;
            }
            if c == b'\\' && !raw {
                self.emit(i, TokenKind::String);
                if interp
                    && self.s.has(flag::PAREN_INTERP)
                    && i + 1 < self.end
                    && self.b[i + 1] == b'('
                    && self.hole(i, 2, b'(', b')')
                {
                    i = self.i;
                    continue;
                }
                let e = escape_end(self.b, i, self.end);
                if e >= self.end {
                    // A backslash ending the line runs the string on.
                    self.emit(self.end, TokenKind::Escape);
                    return Some(self.state(STR, kind));
                }
                self.emit(e, TokenKind::Escape);
                i = e;
                continue;
            }
            if interp {
                if c == b'$' && self.s.has(flag::DOLLAR_INTERP) {
                    if i + 1 < self.end && self.b[i + 1] == b'{' {
                        self.emit(i, TokenKind::String);
                        if self.hole(i, 2, b'{', b'}') {
                            i = self.i;
                            continue;
                        }
                    } else if i + 1 < self.end && self.ident_start(self.b[i + 1]) {
                        self.emit(i, TokenKind::String);
                        self.emit(i + 1, TokenKind::Escape);
                        let e = self.ident_end(i + 1);
                        self.emit(e, TokenKind::Variable);
                        i = e;
                        continue;
                    }
                } else if c == b'{'
                    && self.s.has(flag::PY_PREFIX)
                    && !self.s.has(flag::DOLLAR_INTERP)
                {
                    self.emit(i, TokenKind::String);
                    if i + 1 < self.end && self.b[i + 1] == b'{' {
                        self.emit(i + 2, TokenKind::Escape);
                        i += 2;
                        continue;
                    }
                    if self.hole(i, 1, b'{', b'}') {
                        i = self.i;
                        continue;
                    }
                } else if c == b'}'
                    && self.s.has(flag::PY_PREFIX)
                    && !self.s.has(flag::DOLLAR_INTERP)
                    && i + 1 < self.end
                    && self.b[i + 1] == b'}'
                {
                    self.emit(i, TokenKind::String);
                    self.emit(i + 2, TokenKind::Escape);
                    i += 2;
                    continue;
                }
            }
            i += 1;
        }
        self.emit(self.end, TokenKind::String);
        let multiline = triple
            || q == Q_BACKTICK
            || (q == Q_DQ && self.s.has(flag::DQ_MULTILINE))
            || (q == Q_SQ && self.s.has(flag::SQ_MULTILINE));
        multiline.then(|| self.state(STR, kind))
    }

    /// A hole in a string opened by `open_len` bytes at `at`, whose
    /// bracket `open` closes with `close` on this line: its code lexed. False
    /// when it does not close on the line.
    fn hole(&mut self, at: usize, open_len: usize, open: u8, close: u8) -> bool {
        let mut depth = 0;
        let mut j = at + open_len;
        let mut found = None;
        while j < self.end {
            let c = self.b[j];
            if c == open {
                depth += 1;
            } else if c == close {
                if depth == 0 {
                    found = Some(j);
                    break;
                }
                depth -= 1;
            }
            j += 1;
        }
        let Some(close_at) = found else {
            return false;
        };
        self.emit(at + open_len, TokenKind::Escape);
        let (end, prev) = (self.end, self.prev);
        self.end = close_at;
        self.prev = Prev::Open;
        self.code();
        self.end = end;
        self.prev = prev;
        self.emit(close_at + 1, TokenKind::Escape);
        true
    }

    /// The rest of a raw string closed by `"` and `hashes` hashes.
    fn raw_body(&mut self, hashes: u32) -> Option<u32> {
        let h = hashes as usize;
        let mut i = self.i;
        while i < self.end {
            if self.b[i] == b'"'
                && self.b[i + 1..self.end].len() >= h
                && self.b[i + 1..i + 1 + h].iter().all(|&c| c == b'#')
            {
                self.emit(i + 1 + h, TokenKind::String);
                self.prev = Prev::Value;
                return None;
            }
            i += 1;
        }
        self.emit(self.end, TokenKind::String);
        Some(self.state(RAW, hashes))
    }

    /// The rest of a C++ raw string whose delimiter hashes to `h`.
    fn cpp_raw_body(&mut self, h: u32) -> Option<u32> {
        let mut i = self.i;
        while i < self.end {
            if self.b[i] == b')' {
                let rest = &self.b[i + 1..self.end];
                if let Some(p) = rest.iter().take(17).position(|&c| c == b'"')
                    && delim_hash(&rest[..p]) == h
                {
                    self.emit(i + 2 + p, TokenKind::String);
                    self.prev = Prev::Value;
                    return None;
                }
            }
            i += 1;
        }
        self.emit(self.end, TokenKind::String);
        Some(self.state(CPP_RAW, h))
    }

    /// A quoted name, its quote `q` at the cursor.
    fn quoted_name(&mut self, q: u8) -> Option<u32> {
        let close = self.b[self.i + 1..self.end]
            .iter()
            .position(|&c| c == q)
            .map_or(self.end, |p| self.i + 2 + p);
        self.emit(close, TokenKind::Variable);
        self.prev = Prev::Name;
        None
    }

    /// A character literal at the cursor.
    fn char_lit(&mut self) {
        let mut j = self.i + 1;
        while j < self.end && self.b[j] != b'\'' {
            j = if self.b[j] == b'\\' {
                escape_end(self.b, j, self.end)
            } else {
                j + utf8_len(self.b[j])
            };
        }
        let e = (j + 1).min(self.end);
        // Its escapes stand out.
        let start = self.i;
        let mut k = start + 1;
        self.emit(k, TokenKind::Char);
        while k < e {
            if self.b[k] == b'\\' {
                let x = escape_end(self.b, k, e);
                self.emit(x, TokenKind::Escape);
                k = x;
            } else {
                k += 1;
                self.emit(k.min(e), TokenKind::Char);
            }
        }
        self.i = e;
        self.prev = Prev::Value;
    }

    /// A number at the cursor.
    fn number(&mut self) {
        let mut i = self.i;
        let b = self.b;
        let end = self.end;
        let digit_sep = |c: u8| c.is_ascii_digit() || c == b'_';
        if b[i] == b'0'
            && i + 1 < end
            && matches!(b[i + 1], b'x' | b'X' | b'b' | b'B' | b'o' | b'O')
        {
            i += 2;
            while i < end && (b[i].is_ascii_hexdigit() || b[i] == b'_') {
                i += 1;
            }
        } else {
            while i < end
                && (digit_sep(b[i])
                    || (b[i] == b'\''
                        && self.s.has(flag::DIGIT_QUOTE)
                        && i + 1 < end
                        && b[i + 1].is_ascii_digit()))
            {
                i += 1;
            }
            if i < end && b[i] == b'.' {
                let n = if i + 1 < end { b[i + 1] } else { 0 };
                if n.is_ascii_digit() {
                    i += 1;
                    while i < end && digit_sep(b[i]) {
                        i += 1;
                    }
                } else if !(n.is_ascii_alphabetic() || n == b'.' || n == b'_') {
                    i += 1;
                }
            }
            if i < end && matches!(b[i], b'e' | b'E') {
                let mut j = i + 1;
                if j < end && matches!(b[j], b'+' | b'-') {
                    j += 1;
                }
                if j < end && b[j].is_ascii_digit() {
                    i = j;
                    while i < end && digit_sep(b[i]) {
                        i += 1;
                    }
                }
            }
        }
        // A suffix: `u32`, `f`, `L`, `n`.
        while i < end && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        self.emit(i, TokenKind::Number);
        self.prev = Prev::Value;
    }

    /// A regular expression at the cursor, its `/` there; false when the
    /// line holds no close for it.
    fn regex(&mut self) -> bool {
        let b = self.b;
        let mut j = self.i + 1;
        let mut class = false;
        while j < self.end {
            match b[j] {
                b'\\' => j += 1,
                b'[' => class = true,
                b']' => class = false,
                b'/' if !class => break,
                _ => {}
            }
            j += 1;
        }
        if j >= self.end || j == self.i + 1 {
            return false;
        }
        let mut e = j + 1;
        while e < self.end && b[e].is_ascii_alphabetic() {
            e += 1;
        }
        let mut k = self.i;
        while k < j {
            if b[k] == b'\\' {
                self.emit(k, TokenKind::String);
                let x = (k + 1 + utf8_len(b[(k + 1).min(j)])).min(j);
                self.emit(x, TokenKind::Escape);
                k = x;
            } else {
                k += 1;
            }
        }
        self.emit(e, TokenKind::String);
        self.prev = Prev::Value;
        true
    }

    /// The rest of a template string's text.
    fn template_body(&mut self) -> Option<u32> {
        let mut i = self.i;
        while i < self.end {
            match self.b[i] {
                b'`' => {
                    self.emit(i + 1, TokenKind::String);
                    self.prev = Prev::Value;
                    return None;
                }
                b'\\' => {
                    self.emit(i, TokenKind::String);
                    let e = escape_end(self.b, i, self.end);
                    self.emit(e, TokenKind::Escape);
                    i = e;
                }
                b'$' if i + 1 < self.end && self.b[i + 1] == b'{' => {
                    self.emit(i, TokenKind::String);
                    self.emit(i + 2, TokenKind::Escape);
                    self.holes.push();
                    self.prev = Prev::Open;
                    return None;
                }
                _ => i += 1,
            }
        }
        self.emit(self.end, TokenKind::String);
        Some(self.state(TEMPLATE, 0))
    }

    /// Whether the `<` at the cursor opens a JSX tag.
    fn jsx_starts(&self) -> bool {
        let n = self.peek(1);
        let closing = n == b'/' && (self.peek(2).is_ascii_alphabetic() || self.peek(2) == b'>');
        closing
            || (matches!(self.prev, Prev::Start | Prev::Open)
                && (n.is_ascii_alphabetic() || n == b'>'))
    }

    /// A JSX tag at the cursor.
    fn jsx_open(&mut self) -> Option<u32> {
        let mut j = self.i + 1;
        if self.peek(1) == b'/' {
            j += 1;
        }
        self.emit(j, TokenKind::Punctuation);
        let mut e = j;
        while e < self.end
            && (self.b[e].is_ascii_alphanumeric() || matches!(self.b[e], b'_' | b'.' | b':' | b'-'))
        {
            e += 1;
        }
        if e > j {
            let kind = if self.b[j].is_ascii_uppercase() {
                TokenKind::Type
            } else {
                TokenKind::Tag
            };
            self.emit(e, kind);
        }
        self.jsx_attrs()
    }

    /// A JSX tag's attributes, to its `>`.
    fn jsx_attrs(&mut self) -> Option<u32> {
        while self.i < self.end {
            let c = self.b[self.i];
            match c {
                b' ' | b'\t' | b'\r' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Text);
                }
                b'>' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Punctuation);
                    self.prev = Prev::Open;
                    return None;
                }
                b'/' if self.peek(1) == b'>' => {
                    let i = self.i + 2;
                    self.emit(i, TokenKind::Punctuation);
                    self.prev = Prev::Value;
                    return None;
                }
                b'=' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Operator);
                }
                b'"' | b'\'' => {
                    let close = self.b[self.i + 1..self.end]
                        .iter()
                        .position(|&x| x == c)
                        .map_or(self.end, |p| self.i + 2 + p);
                    self.emit(close, TokenKind::String);
                }
                b'{' => {
                    let at = self.i;
                    if !self.hole(at, 1, b'{', b'}') {
                        // Its code runs on past the line.
                        let i = self.i + 1;
                        self.emit(i, TokenKind::Bracket);
                        self.prev = Prev::Open;
                        return Some(self.code());
                    }
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let mut e = self.i;
                    while e < self.end
                        && (self.b[e].is_ascii_alphanumeric()
                            || matches!(self.b[e], b'_' | b'-' | b':'))
                    {
                        e += 1;
                    }
                    self.emit(e, TokenKind::Property);
                }
                c => {
                    let i = (self.i + utf8_len(c)).min(self.end);
                    self.emit(i, TokenKind::Text);
                }
            }
        }
        Some(self.state(JSX_TAG, 0))
    }
}
