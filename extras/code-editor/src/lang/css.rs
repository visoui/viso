//! CSS, and SCSS and Less over it.
//!
//! What a word is depends on the block it is in: in a rule's block a word
//! before `:` is a property and what follows a value; elsewhere — the top
//! level, a `@media` block — words are selectors. The state keeps the
//! blocks open, which kind each is, whether a value runs on, and whether a
//! block comment does: fourteen bits.

use super::family::{Out, utf8_len};
use crate::highlight::{Token, TokenKind};

const COMMENT: u32 = 1;
const VALUE: u32 = 2;
/// An at-rule whose block holds rules is waiting for its `{`.
const NEST: u32 = 4;

/// The at-rules whose blocks hold rules rather than declarations.
const NESTING: &[&[u8]] = &[
    b"media",
    b"supports",
    b"document",
    b"layer",
    b"container",
    b"scope",
    b"starting-style",
    b"keyframes",
    b"-webkit-keyframes",
    b"include",
    b"mixin",
    b"if",
    b"else",
    b"each",
    b"for",
];

struct Css<'a, 'o> {
    b: &'a [u8],
    i: usize,
    o: Out<'o>,
    flags: u32,
    depth: u32,
    /// Bit `n` set: block `n + 1` holds declarations.
    decl: u32,
    /// SCSS or Less: `//` comments and `$` variables.
    sass: bool,
    /// Inside an at-rule's prelude.
    prelude: bool,
}

/// Lexes a line of CSS (`sass` for SCSS and Less) from `state` into `out`.
pub(crate) fn lex(state: u32, line: &str, out: &mut Vec<Token>, sass: bool) -> u32 {
    let b = line.as_bytes();
    let mut l = Css {
        b,
        i: 0,
        o: Out { v: out, at: 0 },
        flags: state & 7,
        depth: (state >> 3) & 7,
        decl: (state >> 6) & 0x7f,
        sass,
        prelude: false,
    };
    if l.flags & COMMENT != 0 && !l.comment() {
        return l.state();
    }
    while l.i < b.len() {
        l.step();
        if l.flags & COMMENT != 0 {
            break;
        }
    }
    l.state()
}

impl Css<'_, '_> {
    fn state(&self) -> u32 {
        self.flags | (self.depth.min(7) << 3) | ((self.decl & 0x7f) << 6)
    }

    fn emit(&mut self, end: usize, kind: TokenKind) {
        self.o.to(end, kind);
        self.i = end;
    }

    fn in_decl(&self) -> bool {
        self.depth > 0 && self.decl & (1 << (self.depth - 1).min(6)) != 0
    }

    /// The rest of a block comment; false when it runs past the line.
    fn comment(&mut self) -> bool {
        match self.b[self.i..].windows(2).position(|w| w == b"*/") {
            Some(p) => {
                let i = self.i + p + 2;
                self.emit(i, TokenKind::Comment);
                self.flags &= !COMMENT;
                true
            }
            None => {
                self.emit(self.b.len(), TokenKind::Comment);
                self.flags |= COMMENT;
                false
            }
        }
    }

    fn name_end(&self, mut i: usize) -> usize {
        while i < self.b.len() {
            let c = self.b[i];
            if c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 {
                i += utf8_len(c);
            } else if c == b'\\' && i + 1 < self.b.len() {
                i += 1 + utf8_len(self.b[i + 1]);
            } else {
                break;
            }
        }
        i.min(self.b.len())
    }

    fn is_name_start(c: u8) -> bool {
        c.is_ascii_alphabetic() || c == b'-' || c == b'_' || c >= 0x80
    }

    /// Whether a `{` comes before a `;` on the rest of the line.
    fn opens_block(&self, from: usize) -> bool {
        for &c in &self.b[from..] {
            match c {
                b'{' => return true,
                b';' | b'}' => return false,
                _ => {}
            }
        }
        false
    }

    fn step(&mut self) {
        let b = self.b;
        let c = b[self.i];
        let n = b.get(self.i + 1).copied().unwrap_or(0);
        match c {
            b' ' | b'\t' | b'\r' => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Text);
            }
            b'/' if n == b'*' => {
                self.i += 2;
                self.comment();
            }
            b'/' if n == b'/' && self.sass => self.emit(b.len(), TokenKind::Comment),
            b'"' | b'\'' => {
                let mut j = self.i + 1;
                while j < b.len() && b[j] != c {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                self.emit((j + 1).min(b.len()), TokenKind::String);
            }
            b'{' => {
                let decl = self.flags & NEST == 0;
                self.depth = (self.depth + 1).min(7);
                let bit = 1 << (self.depth - 1).min(6);
                if decl {
                    self.decl |= bit;
                } else {
                    self.decl &= !bit;
                }
                self.flags &= !(NEST | VALUE);
                self.prelude = false;
                let i = self.i + 1;
                self.emit(i, TokenKind::Bracket);
            }
            b'}' => {
                self.depth = self.depth.saturating_sub(1);
                self.flags &= !VALUE;
                let i = self.i + 1;
                self.emit(i, TokenKind::Bracket);
            }
            b';' => {
                self.flags &= !(VALUE | NEST);
                self.prelude = false;
                let i = self.i + 1;
                self.emit(i, TokenKind::Punctuation);
            }
            b'@' => {
                let e = self.name_end(self.i + 1);
                let word = &b[self.i + 1..e];
                let variable = self.sass && b[e..].iter().find(|c| **c != b' ') == Some(&b':');
                if variable {
                    self.emit(e, TokenKind::Variable);
                } else {
                    if NESTING.contains(&word) {
                        self.flags |= NEST;
                    }
                    self.prelude = true;
                    self.emit(e.max(self.i + 1), TokenKind::Keyword);
                }
            }
            b'$' if self.sass && Self::is_name_start(n) => {
                let e = self.name_end(self.i + 1);
                self.emit(e, TokenKind::Variable);
            }
            _ if self.flags & VALUE != 0 || self.prelude => self.value(),
            _ if self.in_decl() && Self::is_name_start(c) && !self.opens_block(self.i) => {
                // A property.
                let e = self.name_end(self.i);
                let kind = if b[self.i..e].starts_with(b"--") {
                    TokenKind::Variable
                } else {
                    TokenKind::Property
                };
                self.emit(e, kind);
                let rest = &b[e..];
                let sp = rest
                    .iter()
                    .take_while(|&&c| c == b' ' || c == b'\t')
                    .count();
                if rest.get(sp) == Some(&b':') {
                    self.emit(e + sp, TokenKind::Text);
                    self.emit(e + sp + 1, TokenKind::Punctuation);
                    self.flags |= VALUE;
                }
            }
            _ => self.selector(),
        }
    }

    /// One token of a selector.
    fn selector(&mut self) {
        let b = self.b;
        let c = b[self.i];
        let n = b.get(self.i + 1).copied().unwrap_or(0);
        match c {
            b'.' if Self::is_name_start(n) => {
                let e = self.name_end(self.i + 1);
                self.emit(e, TokenKind::Type);
            }
            b'#' if Self::is_name_start(n) || n.is_ascii_digit() => {
                let e = self.name_end(self.i + 1);
                self.emit(e, TokenKind::Constant);
            }
            b':' => {
                let from = self.i + if n == b':' { 2 } else { 1 };
                let e = self.name_end(from);
                self.emit(e.max(from), TokenKind::Attribute);
            }
            b'[' => {
                let close = b[self.i..]
                    .iter()
                    .position(|&x| x == b']')
                    .map_or(b.len(), |p| self.i + p + 1);
                let i = self.i + 1;
                self.emit(i, TokenKind::Bracket);
                let e = self.name_end(self.i);
                self.emit(e, TokenKind::Property);
                while self.i < close.saturating_sub(1) {
                    let ch = b[self.i];
                    if ch == b'"' || ch == b'\'' {
                        let q = b[self.i + 1..close]
                            .iter()
                            .position(|&x| x == ch)
                            .map_or(close - 1, |p| self.i + p + 2);
                        self.emit(q.min(close), TokenKind::String);
                    } else if Self::is_name_start(ch) {
                        let e = self.name_end(self.i);
                        self.emit(e.min(close), TokenKind::String);
                    } else {
                        let i = self.i + utf8_len(ch);
                        self.emit(i.min(close), TokenKind::Operator);
                    }
                }
                self.emit(close, TokenKind::Bracket);
            }
            b'0'..=b'9' => self.number(),
            c if Self::is_name_start(c) => {
                let e = self.name_end(self.i);
                let kind = if b[e..].first() == Some(&b'(') {
                    TokenKind::Function
                } else {
                    TokenKind::Tag
                };
                self.emit(e, kind);
            }
            b'(' | b')' => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Bracket);
            }
            b',' => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Punctuation);
            }
            _ => {
                let i = self.i + utf8_len(c);
                self.emit(i.min(b.len()), TokenKind::Operator);
            }
        }
    }

    /// One token of a value, or of an at-rule's prelude.
    fn value(&mut self) {
        let b = self.b;
        let c = b[self.i];
        let n = b.get(self.i + 1).copied().unwrap_or(0);
        match c {
            b'0'..=b'9' => self.number(),
            b'.' | b'+' | b'-' if n.is_ascii_digit() || (n == b'.' && c != b'.') => self.number(),
            b'#' if n.is_ascii_hexdigit() || Self::is_name_start(n) => {
                let e = self.name_end(self.i + 1);
                self.emit(e, TokenKind::Constant);
            }
            b'!' => {
                let e = self.name_end(self.i + 1);
                self.emit(e, TokenKind::Keyword);
            }
            b'-' if !Self::is_name_start(n)
                || n == b'-' && !Self::is_name_start(b.get(self.i + 2).copied().unwrap_or(0)) =>
            {
                let i = self.i + 1;
                self.emit(i, TokenKind::Operator);
            }
            c if Self::is_name_start(c) => {
                let e = self.name_end(self.i);
                let w = &b[self.i..e];
                let next = b[e..].first().copied();
                let kind = if next == Some(b'(') {
                    TokenKind::Function
                } else if w.starts_with(b"--") {
                    TokenKind::Variable
                } else if self.prelude && matches!(w, b"and" | b"not" | b"only" | b"or") {
                    TokenKind::Keyword
                } else if self.prelude && b[e..].iter().find(|c| **c != b' ') == Some(&b':') {
                    TokenKind::Property
                } else {
                    TokenKind::Constant
                };
                self.emit(e.max(self.i + 1), kind);
            }
            b'(' | b')' | b'[' | b']' => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Bracket);
            }
            b',' | b':' => {
                let i = self.i + 1;
                self.emit(i, TokenKind::Punctuation);
            }
            _ => {
                let i = self.i + utf8_len(c);
                self.emit(i.min(b.len()), TokenKind::Operator);
            }
        }
    }

    /// A number and its unit at the cursor.
    fn number(&mut self) {
        let b = self.b;
        let mut e = self.i;
        if matches!(b[e], b'+' | b'-') {
            e += 1;
        }
        while e < b.len() && (b[e].is_ascii_digit() || b[e] == b'.') {
            e += 1;
        }
        if e < b.len()
            && matches!(b[e], b'e' | b'E')
            && b.get(e + 1).is_some_and(u8::is_ascii_digit)
        {
            e += 1;
            while e < b.len() && b[e].is_ascii_digit() {
                e += 1;
            }
        }
        while e < b.len() && (b[e].is_ascii_alphabetic() || b[e] == b'%') {
            e += 1;
        }
        self.emit(e.max(self.i + 1), TokenKind::Number);
    }
}
