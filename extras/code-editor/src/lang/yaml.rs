//! YAML.
//!
//! A key is what comes before `: `; a value is a scalar, a quoted string, an
//! anchor or alias, a tag, or a flow collection. A block scalar (`|`, `>`)
//! takes every line indented past the line that opened it, so the state is
//! that line's indentation; a quoted string runs on over lines.

use super::family::{Out, utf8_len};
use crate::highlight::{Token, TokenKind};

const BLOCK: u32 = 1;
const DOUBLE: u32 = 2;
const SINGLE: u32 = 3;

/// Lexes a line of YAML from `state` into `out`.
pub(crate) fn lex(state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut o = Out { v: out, at: 0 };
    let indent = b.iter().take_while(|&&c| c == b' ').count();
    let blank = b[indent..]
        .iter()
        .all(|c| matches!(c, b' ' | b'\t' | b'\r'));
    let mut i = 0;
    match state & 3 {
        BLOCK => {
            let parent = (state >> 2) as usize;
            if blank || indent > parent {
                o.to(b.len(), TokenKind::String);
                return state;
            }
        }
        DOUBLE | SINGLE => {
            let q = if state & 3 == DOUBLE { b'"' } else { b'\'' };
            match quoted_end(b, 0, q) {
                Some(e) => {
                    o.to(e, TokenKind::String);
                    i = e;
                }
                None => {
                    o.to(b.len(), TokenKind::String);
                    return state;
                }
            }
        }
        _ => {}
    }
    if i == 0 {
        o.to(indent, TokenKind::Text);
        i = indent;
        let rest = &b[i..];
        if indent == 0 && (rest.starts_with(b"---") || rest.starts_with(b"...")) {
            o.to(3, TokenKind::Keyword);
            i = 3;
        } else if rest.first() == Some(&b'%') {
            o.to(b.len(), TokenKind::Macro);
            return 0;
        }
    }
    let mut flow = 0u32;
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\r' => {
                i += 1;
                o.to(i, TokenKind::Text);
            }
            b'#' if i == 0 || matches!(b[i - 1], b' ' | b'\t') => {
                o.to(b.len(), TokenKind::Comment);
                i = b.len();
            }
            b'-' | b'?' if b.get(i + 1).is_none_or(|n| matches!(n, b' ' | b'\t')) => {
                i += 1;
                o.to(i, TokenKind::Punctuation);
            }
            b'"' | b'\'' => match quoted_end(b, i + 1, c) {
                Some(e) => {
                    let kind = if key_follows(b, e) {
                        TokenKind::Property
                    } else {
                        TokenKind::String
                    };
                    o.to(e, kind);
                    i = e;
                }
                None => {
                    o.to(b.len(), TokenKind::String);
                    return if c == b'"' { DOUBLE } else { SINGLE };
                }
            },
            b'&' | b'*' if b.get(i + 1).is_some_and(|n| !matches!(n, b' ' | b'\t')) => {
                let e = word_end(b, i + 1, flow > 0);
                o.to(e, TokenKind::Label);
                i = e;
            }
            b'!' => {
                let e = word_end(b, i + 1, flow > 0);
                o.to(e, TokenKind::Type);
                i = e;
            }
            b'|' | b'>'
                if flow == 0 && {
                    let mut e = i + 1;
                    while e < b.len() && matches!(b[e], b'-' | b'+' | b'0'..=b'9') {
                        e += 1;
                    }
                    let tail = &b[e..];
                    let tail = &tail[tail
                        .iter()
                        .take_while(|&&c| c == b' ' || c == b'\t')
                        .count()..];
                    tail.is_empty() || tail[0] == b'#'
                } =>
            {
                let mut e = i + 1;
                while e < b.len() && matches!(b[e], b'-' | b'+' | b'0'..=b'9') {
                    e += 1;
                }
                o.to(e, TokenKind::Operator);
                let rest = &b[e..];
                if let Some(p) = rest.iter().position(|&c| c == b'#') {
                    o.to(e + p, TokenKind::Text);
                    o.to(b.len(), TokenKind::Comment);
                } else {
                    o.to(b.len(), TokenKind::Text);
                }
                return BLOCK | ((indent.min(0x3fff_ffff) as u32) << 2);
            }
            b'[' | b'{' => {
                flow += 1;
                i += 1;
                o.to(i, TokenKind::Bracket);
            }
            b']' | b'}' => {
                flow = flow.saturating_sub(1);
                i += 1;
                o.to(i, TokenKind::Bracket);
            }
            b',' if flow > 0 => {
                i += 1;
                o.to(i, TokenKind::Punctuation);
            }
            b':' if b
                .get(i + 1)
                .is_none_or(|n| matches!(n, b' ' | b'\t' | b',' | b']' | b'}')) =>
            {
                i += 1;
                o.to(i, TokenKind::Punctuation);
            }
            _ => {
                // A plain scalar, to a `: `, a ` #`, or in flow a separator.
                let start = i;
                let mut e = i;
                while e < b.len() {
                    let ch = b[e];
                    if ch == b':'
                        && b.get(e + 1)
                            .is_none_or(|n| matches!(n, b' ' | b'\t' | b',' | b']' | b'}'))
                    {
                        break;
                    }
                    if ch == b'#' && e > start && matches!(b[e - 1], b' ' | b'\t') {
                        break;
                    }
                    if flow > 0 && matches!(ch, b',' | b'[' | b']' | b'{' | b'}') {
                        break;
                    }
                    e += utf8_len(ch);
                }
                let e = e.min(b.len());
                // Spaces before a comment are not the scalar's.
                let mut v = e;
                while v > start && matches!(b[v - 1], b' ' | b'\t') {
                    v -= 1;
                }
                let w = &b[start..v];
                let kind = if e < b.len() && b[e] == b':' {
                    TokenKind::Property
                } else {
                    scalar_kind(w)
                };
                o.to(v, kind);
                o.to(e, TokenKind::Text);
                i = e.max(start + 1).min(b.len());
                o.to(i, kind);
            }
        }
    }
    0
}

/// What plain scalar `w` is.
fn scalar_kind(w: &[u8]) -> TokenKind {
    match w {
        b"true" | b"false" | b"True" | b"False" | b"TRUE" | b"FALSE" | b"yes" | b"no" | b"on"
        | b"off" | b"null" | b"Null" | b"NULL" | b"~" => TokenKind::Builtin,
        _ => {
            let digits = w
                .strip_prefix(b"-")
                .or_else(|| w.strip_prefix(b"+"))
                .unwrap_or(w);
            let number = !digits.is_empty()
                && (digits[0].is_ascii_digit() || (digits[0] == b'.' && digits.len() > 1))
                && digits.iter().all(|c| {
                    c.is_ascii_hexdigit()
                        || matches!(c, b'.' | b'_' | b'x' | b'o' | b'e' | b'E' | b'+' | b'-')
                });
            if number || matches!(digits, b".inf" | b".Inf" | b".nan" | b".NaN") {
                TokenKind::Number
            } else {
                TokenKind::String
            }
        }
    }
}

/// The end of a name after `&`, `*` or `!` from `i`.
fn word_end(b: &[u8], mut i: usize, flow: bool) -> usize {
    while i < b.len()
        && !matches!(b[i], b' ' | b'\t')
        && !(flow && matches!(b[i], b',' | b']' | b'}'))
    {
        i += utf8_len(b[i]);
    }
    i.min(b.len())
}

/// Where a string quoted by `q` from `i` closes, past its quote.
fn quoted_end(b: &[u8], mut i: usize, q: u8) -> Option<usize> {
    while i < b.len() {
        if q == b'"' && b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == q {
            if q == b'\'' && b.get(i + 1) == Some(&b'\'') {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Whether a `:` that makes what ends at `e` a key comes next.
fn key_follows(b: &[u8], e: usize) -> bool {
    let rest = &b[e..];
    let n = rest.iter().take_while(|&&c| c == b' ').count();
    rest.get(n) == Some(&b':') && rest.get(n + 1).is_none_or(|c| matches!(c, b' ' | b'\t'))
}
