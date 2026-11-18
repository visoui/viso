//! HTML and XML.
//!
//! Tags and their attributes, comments, character references, doctypes and
//! processing instructions; in HTML a `<script>`'s text is JavaScript and a
//! `<style>`'s CSS, lexed by those languages with their own state carried
//! in this one's, to the `</script` or `</style` that ends them.

use super::family::{Out, utf8_len};
use crate::highlight::{Token, TokenKind};

const TEXT: u32 = 0;
const COMMENT: u32 = 1;
/// Inside a tag; what it opens and the quote of a value open over lines
/// above.
const TAG: u32 = 2;
const SCRIPT: u32 = 3;
const STYLE: u32 = 4;
const CDATA: u32 = 5;
/// Inside `<!…>` or `<?…?>`.
const DECL: u32 = 6;

// A tag's payload.
const OPENS_SCRIPT: u32 = 1;
const OPENS_STYLE: u32 = 2;
const IN_DQ: u32 = 4;
const IN_SQ: u32 = 8;

struct Ml<'a, 'o> {
    line: &'a str,
    b: &'a [u8],
    i: usize,
    o: Out<'o>,
    xml: bool,
}

/// Lexes a line of HTML (or XML, with `xml`) from `state` into `out`.
pub(crate) fn lex(state: u32, line: &str, out: &mut Vec<Token>, xml: bool) -> u32 {
    let mut l = Ml {
        line,
        b: line.as_bytes(),
        i: 0,
        o: Out { v: out, at: 0 },
        xml,
    };
    let payload = state >> 3;
    let mut state = match state & 7 {
        COMMENT => l.until(b"-->", TokenKind::Comment, COMMENT),
        TAG => l.attrs(payload),
        SCRIPT => l.embedded(payload, true),
        STYLE => l.embedded(payload, false),
        CDATA => l.until(b"]]>", TokenKind::String, CDATA),
        DECL => l.until(b">", TokenKind::Macro, DECL),
        _ => TEXT,
    };
    while state == TEXT && l.i < l.b.len() {
        state = l.text();
    }
    state
}

impl Ml<'_, '_> {
    fn emit(&mut self, end: usize, kind: TokenKind) {
        self.o.to(end, kind);
        self.i = end;
    }

    /// To past `close` in `kind`; `mode` when the line ends first.
    fn until(&mut self, close: &[u8], kind: TokenKind, mode: u32) -> u32 {
        match self.b[self.i..]
            .windows(close.len())
            .position(|w| w == close)
        {
            Some(p) => {
                let i = self.i + p + close.len();
                self.emit(i, kind);
                TEXT
            }
            None => {
                self.emit(self.b.len(), kind);
                mode
            }
        }
    }

    /// Text up to the next markup, and that markup.
    fn text(&mut self) -> u32 {
        let b = self.b;
        let c = b[self.i];
        match c {
            b'<' => {
                let rest = &b[self.i..];
                if rest.starts_with(b"<!--") {
                    self.emit(self.i + 4, TokenKind::Comment);
                    return self.until(b"-->", TokenKind::Comment, COMMENT);
                }
                if rest.starts_with(b"<![CDATA[") {
                    self.emit(self.i + 9, TokenKind::Punctuation);
                    let st = self.until(b"]]>", TokenKind::String, CDATA);
                    return st;
                }
                if rest.starts_with(b"<!") || rest.starts_with(b"<?") {
                    return self.until(b">", TokenKind::Macro, DECL);
                }
                let closing = rest.get(1) == Some(&b'/');
                let from = self.i + 1 + usize::from(closing);
                let mut e = from;
                while e < b.len()
                    && (b[e].is_ascii_alphanumeric()
                        || matches!(b[e], b'-' | b'_' | b':' | b'.')
                        || b[e] >= 0x80)
                {
                    e += utf8_len(b[e]);
                }
                let e = e.min(b.len());
                if e == from {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Text);
                    return TEXT;
                }
                self.emit(from, TokenKind::Punctuation);
                self.emit(e, TokenKind::Tag);
                let name = &b[from..e];
                let opens = if self.xml || closing {
                    0
                } else if name.eq_ignore_ascii_case(b"script") {
                    OPENS_SCRIPT
                } else if name.eq_ignore_ascii_case(b"style") {
                    OPENS_STYLE
                } else {
                    0
                };
                self.attrs(opens)
            }
            b'&' => {
                let e = b[self.i..]
                    .iter()
                    .take(32)
                    .position(|&x| x == b';')
                    .map(|p| self.i + p + 1);
                let ok = e.is_some_and(|e| {
                    b[self.i + 1..e - 1]
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || *c == b'#')
                        && e > self.i + 2
                });
                match e {
                    Some(e) if ok => self.emit(e, TokenKind::Escape),
                    _ => {
                        let i = self.i + 1;
                        self.emit(i, TokenKind::Text);
                    }
                }
                TEXT
            }
            _ => {
                let e = b[self.i..]
                    .iter()
                    .position(|&x| x == b'<' || x == b'&')
                    .map_or(b.len(), |p| self.i + p);
                self.emit(e.max(self.i + 1), TokenKind::Text);
                TEXT
            }
        }
    }

    /// A tag's attributes, to its `>`; `payload` what the tag opens and the
    /// quote open from the line above.
    fn attrs(&mut self, payload: u32) -> u32 {
        let b = self.b;
        let opens = payload & 3;
        if payload & (IN_DQ | IN_SQ) != 0 {
            let q = if payload & IN_DQ != 0 { b'"' } else { b'\'' };
            match b[self.i..].iter().position(|&x| x == q) {
                Some(p) => {
                    let i = self.i + p + 1;
                    self.emit(i, TokenKind::String);
                }
                None => {
                    self.emit(b.len(), TokenKind::String);
                    return TAG | (payload << 3);
                }
            }
        }
        while self.i < b.len() {
            let c = b[self.i];
            match c {
                b'>' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Punctuation);
                    return match opens {
                        OPENS_SCRIPT => self.embedded(0, true),
                        OPENS_STYLE => self.embedded(0, false),
                        _ => TEXT,
                    };
                }
                b'/' if b.get(self.i + 1) == Some(&b'>') => {
                    let i = self.i + 2;
                    self.emit(i, TokenKind::Punctuation);
                    return TEXT;
                }
                b'?' if b.get(self.i + 1) == Some(&b'>') => {
                    let i = self.i + 2;
                    self.emit(i, TokenKind::Punctuation);
                    return TEXT;
                }
                b'=' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Operator);
                }
                b'"' | b'\'' => match b[self.i + 1..].iter().position(|&x| x == c) {
                    Some(p) => {
                        let i = self.i + p + 2;
                        self.emit(i, TokenKind::String);
                    }
                    None => {
                        self.emit(b.len(), TokenKind::String);
                        let q = if c == b'"' { IN_DQ } else { IN_SQ };
                        return TAG | ((opens | q) << 3);
                    }
                },
                b' ' | b'\t' | b'\r' => {
                    let i = self.i + 1;
                    self.emit(i, TokenKind::Text);
                }
                _ => {
                    let mut e = self.i;
                    while e < b.len()
                        && !matches!(b[e], b' ' | b'\t' | b'=' | b'>' | b'"' | b'\'' | b'/')
                    {
                        e += utf8_len(b[e]);
                    }
                    let e = e.min(b.len()).max(self.i + 1);
                    self.emit(e, TokenKind::Property);
                }
            }
        }
        TAG | (opens << 3)
    }

    /// A script's (`script`) or a style's text from `inner`, its language's
    /// state, to the tag that ends it.
    fn embedded(&mut self, inner: u32, script: bool) -> u32 {
        let close: &[u8] = if script { b"</script" } else { b"</style" };
        let rest = &self.b[self.i..];
        let end = rest
            .windows(close.len())
            .position(|w| w.eq_ignore_ascii_case(close))
            .map(|p| self.i + p);
        let to = end.unwrap_or(self.b.len());
        let slice = &self.line[self.i..to];
        let next = if script {
            super::family::lex(&super::specs::JAVASCRIPT, inner, slice, self.o.v)
        } else {
            super::css::lex(inner, slice, self.o.v, false)
        };
        self.o.at = to;
        self.i = to;
        match end {
            Some(_) => TEXT,
            None => (if script { SCRIPT } else { STYLE }) | (next << 3),
        }
    }
}
