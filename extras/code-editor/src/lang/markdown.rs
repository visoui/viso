//! Markdown, CommonMark and GitHub's tables, task lists and strikethrough.
//!
//! The block a line opens — heading, quote, list item, fence, rule — is
//! read from its start; the rest is inline markup: code spans, emphasis,
//! links and images, autolinks, raw HTML, escapes and character references.
//! A fenced block's lines are lexed in the language its info string names,
//! that language's state carried in the fence's; YAML front matter is lexed
//! as YAML.

use super::family::{Out, utf8_len};
use super::{Lang, html, yaml};
use crate::highlight::{Token, TokenKind};

/// The first line, where front matter may open.
const START: u32 = 0;
const NORMAL: u32 = 1;
/// Inside a fence: its character, its length, its language, the
/// language's state.
const FENCE: u32 = 2;
const COMMENT: u32 = 3;
const FRONT: u32 = 4;

/// The bits of a fence's language's state that are kept.
const INNER_BITS: u32 = 20;
/// No language: a fence's lines are plain code.
const NO_LANG: u32 = 63;

/// Lexes a line of Markdown from `state` into `out`.
pub(crate) fn lex(state: u32, line: &str, out: &mut Vec<Token>) -> u32 {
    let b = line.as_bytes();
    let mut o = Out { v: out, at: 0 };
    let indent = b.iter().take_while(|&&c| c == b' ').count();
    let rest = &b[indent..];
    match state & 7 {
        FENCE => {
            let tilde = state & 8 != 0;
            let len = 3 + ((state >> 4) & 3) as usize;
            let ch = if tilde { b'~' } else { b'`' };
            let run = rest.iter().take_while(|&&c| c == ch).count();
            if indent <= 3
                && run >= len
                && rest[run..]
                    .iter()
                    .all(|c| matches!(c, b' ' | b'\t' | b'\r'))
            {
                o.to(b.len(), TokenKind::Punctuation);
                return NORMAL;
            }
            let lang = (state >> 6) & 63;
            let inner = state >> 12;
            let next = match Lang::from_index(lang as usize) {
                Some(l) if lang != NO_LANG => l.lex_line(inner, line, o.v),
                _ => {
                    o.to(b.len(), TokenKind::String);
                    0
                }
            };
            return (state & 0xfff) | ((next & ((1 << INNER_BITS) - 1)) << 12);
        }
        COMMENT => {
            return match b.windows(3).position(|w| w == b"-->") {
                Some(p) => {
                    o.to(p + 3, TokenKind::Comment);
                    inline(line, p + 3, &mut o);
                    NORMAL
                }
                None => {
                    o.to(b.len(), TokenKind::Comment);
                    COMMENT
                }
            };
        }
        FRONT => {
            if b == b"---" || b == b"..." {
                o.to(b.len(), TokenKind::Punctuation);
                return NORMAL;
            }
            let next = yaml::lex(state >> 3, line, o.v);
            return FRONT | ((next & 0x1fff_ffff) << 3);
        }
        START if b == b"---" => {
            o.to(b.len(), TokenKind::Punctuation);
            return FRONT;
        }
        _ => {}
    }
    if rest.is_empty() {
        o.to(b.len(), TokenKind::Text);
        return NORMAL;
    }
    o.to(indent, TokenKind::Text);
    let mut i = indent;
    // Quotes, nested.
    while i < b.len() && b[i] == b'>' {
        o.to(i + 1, TokenKind::Punctuation);
        i += 1;
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        o.to(i, TokenKind::Text);
    }
    let rest = &b[i..];
    if rest.is_empty() {
        return NORMAL;
    }
    // A heading.
    let hashes = rest.iter().take_while(|&&c| c == b'#').count();
    if (1..=6).contains(&hashes) && rest.get(hashes).is_none_or(|c| *c == b' ' || *c == b'\t') {
        o.to(b.len(), TokenKind::Heading);
        return NORMAL;
    }
    // A fence.
    let c = rest[0];
    if c == b'`' || c == b'~' {
        let run = rest.iter().take_while(|&&x| x == c).count();
        let info = &rest[run..];
        if run >= 3 && !(c == b'`' && info.contains(&b'`')) {
            o.to(i + run, TokenKind::Punctuation);
            let name = std::str::from_utf8(info).unwrap_or("").trim();
            let name = name
                .split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '{')
                .next()
                .unwrap_or("");
            o.to(b.len(), TokenKind::Attribute);
            let lang = Lang::from_name(name).map_or(NO_LANG, |l| l.index() as u32);
            let len = (run.min(6) - 3) as u32;
            return FENCE | (u32::from(c == b'~') << 3) | (len << 4) | (lang << 6);
        }
    }
    // A rule, or a heading's underline.
    if matches!(c, b'-' | b'*' | b'_' | b'=') {
        let marks = rest.iter().filter(|&&x| x == c).count();
        if marks >= 3 && rest.iter().all(|&x| x == c || x == b' ' || x == b'\t') {
            let kind = if c == b'=' {
                TokenKind::Heading
            } else {
                TokenKind::Punctuation
            };
            o.to(b.len(), kind);
            return NORMAL;
        }
    }
    // An HTML comment.
    if rest.starts_with(b"<!--") {
        return match b[i + 4..].windows(3).position(|w| w == b"-->") {
            Some(p) => {
                o.to(i + 4 + p + 3, TokenKind::Comment);
                inline(line, i + 4 + p + 3, &mut o);
                NORMAL
            }
            None => {
                o.to(b.len(), TokenKind::Comment);
                COMMENT
            }
        };
    }
    // A list item, and a task's box.
    let marker = if matches!(c, b'-' | b'*' | b'+') && rest.get(1).is_none_or(|x| *x == b' ') {
        Some(1)
    } else {
        let digits = rest
            .iter()
            .take(9)
            .take_while(|x| x.is_ascii_digit())
            .count();
        (digits > 0
            && rest.get(digits).is_some_and(|x| *x == b'.' || *x == b')')
            && rest.get(digits + 1).is_none_or(|x| *x == b' '))
        .then_some(digits + 1)
    };
    if let Some(m) = marker {
        o.to(i + m, TokenKind::Punctuation);
        i += m;
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        o.to(i, TokenKind::Text);
        let r = &b[i..];
        if r.len() >= 3 && r[0] == b'[' && matches!(r[1], b' ' | b'x' | b'X') && r[2] == b']' {
            o.to(i + 3, TokenKind::Keyword);
            i += 3;
        }
    }
    // A link's definition: `[label]: url`.
    if b[i..].first() == Some(&b'[')
        && let Some(p) = b[i..].windows(2).position(|w| w == b"]:")
    {
        o.to(i + p + 1, TokenKind::Label);
        o.to(i + p + 2, TokenKind::Punctuation);
        let r = &b[i + p + 2..];
        let sp = r.iter().take_while(|&&x| x == b' ').count();
        o.to(i + p + 2 + sp, TokenKind::Text);
        let url = r[sp..].iter().take_while(|&&x| x != b' ').count();
        o.to(i + p + 2 + sp + url, TokenKind::Link);
        o.to(b.len(), TokenKind::String);
        return NORMAL;
    }
    inline(line, i, &mut o);
    NORMAL
}

/// Whether `c` is an ASCII punctuation character: what a backslash escapes.
fn punct(c: u8) -> bool {
    c.is_ascii_punctuation()
}

/// The inline markup of `line` from byte `from`.
fn inline(line: &str, from: usize, o: &mut Out<'_>) {
    let b = line.as_bytes();
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\\' if b.get(i + 1).is_some_and(|&n| punct(n)) => {
                o.to(i, TokenKind::Text);
                o.to(i + 2, TokenKind::Escape);
                i += 2;
            }
            b'`' => {
                let run = b[i..].iter().take_while(|&&x| x == b'`').count();
                let mut j = i + run;
                let mut close = None;
                while j < b.len() {
                    if b[j] == b'`' {
                        let r = b[j..].iter().take_while(|&&x| x == b'`').count();
                        if r == run {
                            close = Some(j + r);
                            break;
                        }
                        j += r;
                    } else {
                        j += 1;
                    }
                }
                o.to(i, TokenKind::Text);
                match close {
                    Some(e) => {
                        o.to(e, TokenKind::String);
                        i = e;
                    }
                    None => {
                        o.to(i + run, TokenKind::Text);
                        i += run;
                    }
                }
            }
            b'*' | b'_' | b'~' => {
                let run = b[i..].iter().take(3).take_while(|&&x| x == c).count();
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + run).copied().unwrap_or(b' ');
                let opens =
                    !next.is_ascii_whitespace() && (c == b'*' || !prev.is_ascii_alphanumeric());
                let close = if opens && (c != b'~' || run == 2) {
                    emphasis_close(b, i + run, c, run)
                } else {
                    None
                };
                o.to(i, TokenKind::Text);
                match close {
                    Some(e) => {
                        let kind = match (c, run) {
                            (b'~', _) => TokenKind::Deleted,
                            (_, 1) => TokenKind::Emphasis,
                            _ => TokenKind::Strong,
                        };
                        o.to(e, kind);
                        i = e;
                    }
                    None => {
                        o.to(i + run, TokenKind::Text);
                        i += run;
                    }
                }
            }
            b'[' | b'!' if c == b'[' || b.get(i + 1) == Some(&b'[') => {
                let open = i + usize::from(c == b'!');
                match link(b, open) {
                    Some((text_end, end)) => {
                        o.to(i, TokenKind::Text);
                        let footnote = b.get(open + 1) == Some(&b'^');
                        if footnote {
                            o.to(text_end, TokenKind::Label);
                        } else {
                            o.to(open + 1, TokenKind::Punctuation);
                            o.to(text_end - 1, TokenKind::Link);
                            o.to(text_end, TokenKind::Punctuation);
                        }
                        if end > text_end {
                            o.to(text_end + 1, TokenKind::Punctuation);
                            o.to(end - 1, TokenKind::String);
                            o.to(end, TokenKind::Punctuation);
                        }
                        i = end;
                    }
                    None => {
                        o.to(i + 1, TokenKind::Text);
                        i += 1;
                    }
                }
            }
            b'<' => {
                let close = b[i..].iter().position(|&x| x == b'>').map(|p| i + p + 1);
                let inner = close.map(|e| &b[i + 1..e - 1]);
                o.to(i, TokenKind::Text);
                match (close, inner) {
                    (Some(e), Some(inner))
                        if inner.starts_with(b"http://")
                            || inner.starts_with(b"https://")
                            || (inner.contains(&b'@') && !inner.contains(&b' ')) =>
                    {
                        o.to(e, TokenKind::Link);
                        i = e;
                    }
                    (Some(e), Some(inner))
                        if inner
                            .first()
                            .is_some_and(|x| x.is_ascii_alphabetic() || *x == b'/') =>
                    {
                        html::lex(0, &line[i..e], o.v, false);
                        o.at = e;
                        i = e;
                    }
                    _ => {
                        o.to(i + 1, TokenKind::Text);
                        i += 1;
                    }
                }
            }
            b'h' if b[i..].starts_with(b"https://") || b[i..].starts_with(b"http://") => {
                let e = b[i..]
                    .iter()
                    .position(|&x| x.is_ascii_whitespace() || x == b')' || x == b'>')
                    .map_or(b.len(), |p| i + p);
                o.to(i, TokenKind::Text);
                o.to(e, TokenKind::Link);
                i = e;
            }
            b'&' => {
                let e = b[i..]
                    .iter()
                    .take(32)
                    .position(|&x| x == b';')
                    .map(|p| i + p + 1);
                o.to(i, TokenKind::Text);
                match e {
                    Some(e)
                        if e > i + 2
                            && b[i + 1..e - 1]
                                .iter()
                                .all(|x| x.is_ascii_alphanumeric() || *x == b'#') =>
                    {
                        o.to(e, TokenKind::Escape);
                        i = e;
                    }
                    _ => {
                        o.to(i + 1, TokenKind::Text);
                        i += 1;
                    }
                }
            }
            b'|' => {
                o.to(i, TokenKind::Text);
                o.to(i + 1, TokenKind::Punctuation);
                i += 1;
            }
            _ => {
                // Plain text, to the next byte that may start markup.
                let mut j = i + utf8_len(c);
                while j < b.len()
                    && !matches!(
                        b[j],
                        b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b'!' | b'<' | b'h' | b'&' | b'|'
                    )
                {
                    j += 1;
                }
                let j = j.min(b.len());
                o.to(j, TokenKind::Text);
                i = j;
            }
        }
    }
}

/// Where emphasis opened by a run of `run` `c`s ends, past its closing run.
fn emphasis_close(b: &[u8], from: usize, c: u8, run: usize) -> Option<usize> {
    let mut j = from;
    while j < b.len() {
        if b[j] == b'`' {
            // A code span inside is skipped whole.
            let r = b[j..].iter().take_while(|&&x| x == b'`').count();
            let close = b[j + r..]
                .windows(r)
                .position(|w| w.iter().all(|&x| x == b'`'));
            j += r + close.map_or(0, |p| p + r);
            continue;
        }
        if b[j] == c {
            let r = b[j..].iter().take_while(|&&x| x == c).count();
            let prev = b[j - 1];
            let next = b.get(j + r).copied().unwrap_or(b' ');
            let closes =
                !prev.is_ascii_whitespace() && (c == b'*' || !next.is_ascii_alphanumeric());
            if closes && r >= run && j > from {
                return Some(j + run);
            }
            j += r;
            continue;
        }
        j += 1;
    }
    None
}

/// A link or image whose `[` is at `open`: where its text ends, past its
/// `]`, and where it ends, past its `(…)` or `[…]` when it has one.
fn link(b: &[u8], open: usize) -> Option<(usize, usize)> {
    let mut depth = 0;
    let mut j = open;
    let mut text_end = None;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    text_end = Some(j + 1);
                    break;
                }
            }
            _ => {}
        }
        j += 1;
    }
    let text_end = text_end?;
    match b.get(text_end) {
        Some(b'(') => {
            let mut depth = 0;
            let mut k = text_end;
            while k < b.len() {
                match b[k] {
                    b'(' => depth += 1,
                    b')' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some((text_end, k + 1));
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
            Some((text_end, text_end))
        }
        Some(b'[') => {
            let close = b[text_end..].iter().position(|&x| x == b']')?;
            Some((text_end, text_end + close + 1))
        }
        _ => Some((text_end, text_end)),
    }
}
