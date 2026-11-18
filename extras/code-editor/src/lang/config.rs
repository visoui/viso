//! Configuration files: TOML, INI, and patches.

use super::family::{Out, escape_end, utf8_len};
use crate::highlight::{Token, TokenKind};

// TOML's state: a multi-line string, and the brackets of an array open over
// lines (a `[` opening a line inside one is no table).
const T_BASIC: u32 = 1;
const T_LITERAL: u32 = 2;

/// Lexes a line of TOML from `state` into `out`.
pub(crate) fn toml(state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut o = Out { v: out, at: 0 };
    let mut depth = (state >> 2) & 0xff;
    let mut i = 0;
    match state & 3 {
        T_BASIC => match multi_end(b, 0, b'"') {
            Some(e) => {
                string_escapes(b, 0, e, &mut o);
                i = e;
            }
            None => {
                string_escapes(b, 0, b.len(), &mut o);
                return state;
            }
        },
        T_LITERAL => match multi_end(b, 0, b'\'') {
            Some(e) => {
                o.to(e, TokenKind::String);
                i = e;
            }
            None => {
                o.to(b.len(), TokenKind::String);
                return state;
            }
        },
        _ => {}
    }
    let first = b.iter().position(|c| !matches!(c, b' ' | b'\t'));
    // A table's header: `[a.b]`, `[[a]]`.
    if i == 0
        && depth == 0
        && let Some(f) = first
        && b[f] == b'['
    {
        o.to(f, TokenKind::Text);
        let double = b.get(f + 1) == Some(&b'[');
        let open = f + 1 + usize::from(double);
        o.to(open, TokenKind::Punctuation);
        let close = b[open..]
            .iter()
            .position(|&c| c == b']')
            .map_or(b.len(), |p| open + p);
        let name = &b[open..close];
        let mut k = open;
        for (n, c) in name.iter().enumerate() {
            if *c == b'.' {
                o.to(open + n, TokenKind::Namespace);
                o.to(open + n + 1, TokenKind::Punctuation);
            }
            k = open + n + 1;
        }
        o.to(k.max(open), TokenKind::Namespace);
        let end = (close + 1 + usize::from(double)).min(b.len());
        o.to(end, TokenKind::Punctuation);
        i = end;
    }
    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\r' => {
                i += 1;
                o.to(i, TokenKind::Text);
            }
            b'#' => {
                o.to(b.len(), TokenKind::Comment);
                i = b.len();
            }
            b'"' | b'\'' => {
                let triple = b[i..].starts_with(if c == b'"' { b"\"\"\"" } else { b"'''" });
                let start = i;
                if triple {
                    match multi_end(b, i + 3, c) {
                        Some(e) => {
                            if c == b'"' {
                                string_escapes(b, start, e, &mut o);
                            } else {
                                o.to(e, TokenKind::String);
                            }
                            i = e;
                        }
                        None => {
                            if c == b'"' {
                                string_escapes(b, start, b.len(), &mut o);
                            } else {
                                o.to(b.len(), TokenKind::String);
                            }
                            let mode = if c == b'"' { T_BASIC } else { T_LITERAL };
                            return mode | (depth << 2);
                        }
                    }
                } else {
                    let mut j = i + 1;
                    while j < b.len() && b[j] != c {
                        j += if c == b'"' && b[j] == b'\\' { 2 } else { 1 };
                    }
                    let e = (j + 1).min(b.len());
                    if is_key(b, e) {
                        o.to(e, TokenKind::Property);
                    } else if c == b'"' {
                        string_escapes(b, start, e, &mut o);
                    } else {
                        o.to(e, TokenKind::String);
                    }
                    i = e;
                }
            }
            b'[' | b'{' => {
                depth += u32::from(c == b'[');
                i += 1;
                o.to(i, TokenKind::Bracket);
            }
            b']' | b'}' => {
                if c == b']' {
                    depth = depth.saturating_sub(1);
                }
                i += 1;
                o.to(i, TokenKind::Bracket);
            }
            b'=' => {
                i += 1;
                o.to(i, TokenKind::Operator);
            }
            b',' | b'.' => {
                i += 1;
                o.to(i, TokenKind::Punctuation);
            }
            _ => {
                let mut e = i;
                while e < b.len()
                    && (b[e].is_ascii_alphanumeric()
                        || matches!(b[e], b'_' | b'-' | b'+' | b':' | b'.'))
                {
                    e += 1;
                }
                if e == i {
                    e = i + utf8_len(c);
                    o.to(e.min(b.len()), TokenKind::Text);
                    i = e.min(b.len());
                    continue;
                }
                let w = &b[i..e];
                if is_key(b, e) || (w.contains(&b'.') && key_dotted(b, i)) {
                    // A bare key, dotted parts and all.
                    let mut k = i;
                    for (n, ch) in w.iter().enumerate() {
                        if *ch == b'.' {
                            o.to(i + n, TokenKind::Property);
                            o.to(i + n + 1, TokenKind::Punctuation);
                        }
                        k = i + n + 1;
                    }
                    o.to(k, TokenKind::Property);
                } else if matches!(w, b"true" | b"false" | b"inf" | b"nan" | b"+inf" | b"-inf") {
                    o.to(e, TokenKind::Builtin);
                } else if w[0].is_ascii_digit() || matches!(w[0], b'+' | b'-') {
                    o.to(e, TokenKind::Number);
                } else {
                    o.to(e, TokenKind::Invalid);
                }
                i = e;
            }
        }
    }
    depth.min(0xff) << 2
}

/// Whether what ends at `e` is a key: an `=` comes next.
fn is_key(b: &[u8], e: usize) -> bool {
    b[e..]
        .iter()
        .find(|c| !matches!(c, b' ' | b'\t'))
        .is_some_and(|&c| c == b'=')
}

/// Whether the dotted word at `i` is a key: an `=` follows it.
fn key_dotted(b: &[u8], i: usize) -> bool {
    let mut e = i;
    while e < b.len() && !matches!(b[e], b'=' | b'#' | b'"' | b'\'') {
        e += 1;
    }
    e < b.len() && b[e] == b'='
}

/// Where a multi-line string closing with three `q` ends, from `i`.
fn multi_end(b: &[u8], i: usize, q: u8) -> Option<usize> {
    let mut j = i;
    while j + 3 <= b.len() {
        if q == b'"' && b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == q && b[j + 1] == q && b[j + 2] == q {
            // Up to two more quotes belong to the string.
            let mut e = j + 3;
            while e < b.len() && b[e] == q && e < j + 5 {
                e += 1;
            }
            return Some(e);
        }
        j += 1;
    }
    None
}

/// A basic string's bytes `start..end`, its escapes standing out.
fn string_escapes(b: &[u8], start: usize, end: usize, o: &mut Out<'_>) {
    let mut j = start;
    while j < end {
        if b[j] == b'\\' {
            o.to(j, TokenKind::String);
            let e = escape_end(b, j, end);
            o.to(e, TokenKind::Escape);
            j = e;
        } else {
            j += 1;
        }
    }
    o.to(end, TokenKind::String);
}

/// Lexes a line of INI into `out`.
pub(crate) fn ini(_: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut o = Out { v: out, at: 0 };
    let Some(f) = b.iter().position(|c| !matches!(c, b' ' | b'\t')) else {
        return 0;
    };
    o.to(f, TokenKind::Text);
    match b[f] {
        b';' | b'#' => o.to(b.len(), TokenKind::Comment),
        b'[' => {
            o.to(f + 1, TokenKind::Punctuation);
            let close = b[f..]
                .iter()
                .position(|&c| c == b']')
                .map_or(b.len(), |p| f + p);
            o.to(close, TokenKind::Namespace);
            o.to(b.len(), TokenKind::Punctuation);
        }
        _ => {
            let eq = b.iter().position(|&c| c == b'=' || c == b':');
            match eq {
                Some(e) => {
                    o.to(e, TokenKind::Property);
                    o.to(e + 1, TokenKind::Operator);
                    let rest = &b[e + 1..];
                    let v = rest
                        .iter()
                        .position(|c| !matches!(c, b' ' | b'\t'))
                        .map_or(b.len(), |p| e + 1 + p);
                    o.to(v, TokenKind::Text);
                    let value = &b[v..];
                    let kind = if value.first().is_some_and(|c| matches!(c, b'"' | b'\'')) {
                        TokenKind::String
                    } else if !value.is_empty()
                        && value.iter().all(|c| c.is_ascii_digit() || *c == b'.')
                    {
                        TokenKind::Number
                    } else if matches!(value, b"true" | b"false" | b"yes" | b"no" | b"on" | b"off")
                    {
                        TokenKind::Builtin
                    } else {
                        TokenKind::String
                    };
                    o.to(b.len(), kind);
                }
                None => o.to(b.len(), TokenKind::Property),
            }
        }
    }
    0
}

/// Lexes a line of a patch into `out`: headers, hunk ranges, and the lines
/// added and removed.
pub(crate) fn patch(_: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut o = Out { v: out, at: 0 };
    let kind = if b.starts_with(b"+++") || b.starts_with(b"---") {
        TokenKind::Heading
    } else if b.starts_with(b"@@") {
        let close = b[2..]
            .windows(2)
            .position(|w| w == b"@@")
            .map_or(b.len(), |p| p + 4);
        o.to(close, TokenKind::Attribute);
        TokenKind::Text
    } else if b.starts_with(b"+") {
        TokenKind::Inserted
    } else if b.starts_with(b"-") {
        TokenKind::Deleted
    } else if b.starts_with(b"diff ")
        || b.starts_with(b"index ")
        || b.starts_with(b"new file")
        || b.starts_with(b"deleted file")
        || b.starts_with(b"similarity")
        || b.starts_with(b"rename ")
    {
        TokenKind::Keyword
    } else if b.starts_with(b"\\") {
        TokenKind::Comment
    } else {
        TokenKind::Text
    };
    o.to(b.len(), kind);
    0
}
