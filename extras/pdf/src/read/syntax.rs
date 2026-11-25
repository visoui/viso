//! A PDF file's objects and the lexer that reads them: numbers, strings,
//! names, arrays, dictionaries, references and streams, read leniently —
//! what a damaged file gets wrong is skipped where it can be, not fatal.

use std::ops::Range;
use std::sync::Arc;

/// An indirect object's number and generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ref {
    pub num: u32,
    pub generation: u16,
}

/// A PDF object.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Vec<u8>),
    Name(Name),
    Array(Vec<Object>),
    Dict(Dict),
    Stream(Stream),
    Ref(Ref),
}

/// A name, its `#xx` escapes decoded.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Name(pub Box<str>);

impl Name {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A dictionary: its keys in the order the file gives them. Dictionaries are
/// small, so a scan beats a hash.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Dict(pub Vec<(Name, Object)>);

impl Dict {
    pub fn get(&self, key: &str) -> Option<&Object> {
        self.0
            .iter()
            .find(|(k, _)| k.as_str() == key)
            .map(|(_, v)| v)
    }

    /// The direct name under `key`.
    pub fn name(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Object::as_name)
    }

    /// The direct number under `key`.
    pub fn num(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Object::as_f64)
    }

    /// The direct integer under `key`.
    pub fn int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(Object::as_i64)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Object)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
}

/// A stream: its dictionary and its encoded bytes, where they lie in the
/// file or held apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub dict: Dict,
    pub data: StreamData,
}

/// Where a stream's encoded bytes are.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamData {
    /// A range of the file.
    File(Range<usize>),
    /// Bytes of their own: an inline image's.
    Owned(Arc<[u8]>),
}

impl Object {
    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            Object::Int(i) => Some(i as f64),
            Object::Real(r) => Some(r),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        self.as_f64().map(|v| v as f32)
    }

    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Object::Int(i) => Some(i),
            Object::Real(r) if r.fract() == 0.0 => Some(r as i64),
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&str> {
        match self {
            Object::Name(n) => Some(n.as_str()),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&[u8]> {
        match self {
            Object::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Object]> {
        match self {
            Object::Array(a) => Some(a),
            _ => None,
        }
    }

    /// The dictionary, a stream's too.
    pub fn as_dict(&self) -> Option<&Dict> {
        match self {
            Object::Dict(d) => Some(d),
            Object::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }

    pub fn as_stream(&self) -> Option<&Stream> {
        match self {
            Object::Stream(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_ref(&self) -> Option<Ref> {
        match *self {
            Object::Ref(r) => Some(r),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Object::Bool(b) => Some(b),
            _ => None,
        }
    }
}

/// Whether `b` is PDF white space.
#[inline]
pub fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | 0)
}

/// Whether `b` ends a token.
#[inline]
pub fn is_delimiter(b: u8) -> bool {
    matches!(
        b,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// What the lexer reads next.
#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    Object(Object),
    /// A bare word: an operator, `obj`, `R`, `stream`, `true` and so on.
    Keyword(&'a [u8]),
    ArrayStart,
    ArrayEnd,
    DictStart,
    DictEnd,
    /// A `{` or `}`, a PostScript calculator's.
    BraceStart,
    BraceEnd,
}

/// How deep arrays and dictionaries may nest.
const MAX_DEPTH: u32 = 64;

/// A cursor over PDF syntax.
pub struct Lexer<'a> {
    pub data: &'a [u8],
    pub pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Self {
        Lexer { data, pos }
    }

    pub fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    /// Skip white space and comments.
    pub fn skip_white(&mut self) {
        while let Some(&b) = self.data.get(self.pos) {
            if is_white(b) {
                self.pos += 1;
            } else if b == b'%' {
                while let Some(&b) = self.data.get(self.pos) {
                    if b == b'\n' || b == b'\r' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    /// The next token, `None` at the end.
    pub fn token(&mut self) -> Option<Token<'a>> {
        self.skip_white();
        let b = self.peek()?;
        Some(match b {
            b'[' => {
                self.pos += 1;
                Token::ArrayStart
            }
            b']' => {
                self.pos += 1;
                Token::ArrayEnd
            }
            b'{' => {
                self.pos += 1;
                Token::BraceStart
            }
            b'}' => {
                self.pos += 1;
                Token::BraceEnd
            }
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                Token::DictStart
            }
            b'>' if self.data.get(self.pos + 1) == Some(&b'>') => {
                self.pos += 2;
                Token::DictEnd
            }
            b'<' => Token::Object(Object::Str(self.hex_string())),
            b'(' => Token::Object(Object::Str(self.literal_string())),
            b'/' => Token::Object(Object::Name(self.name())),
            b'+' | b'-' | b'.' | b'0'..=b'9' => match self.number() {
                Some(n) => Token::Object(n),
                None => Token::Keyword(self.word()),
            },
            b')' | b'>' => {
                // A stray closer: read it as a word of its own.
                self.pos += 1;
                Token::Keyword(&self.data[self.pos - 1..self.pos])
            }
            _ => {
                let word = self.word();
                match word {
                    b"true" => Token::Object(Object::Bool(true)),
                    b"false" => Token::Object(Object::Bool(false)),
                    b"null" => Token::Object(Object::Null),
                    _ => Token::Keyword(word),
                }
            }
        })
    }

    /// A run of regular characters.
    pub fn word(&mut self) -> &'a [u8] {
        let start = self.pos;
        while let Some(&b) = self.data.get(self.pos) {
            if is_white(b) || is_delimiter(b) {
                break;
            }
            self.pos += 1;
        }
        if self.pos == start {
            self.pos += 1;
        }
        &self.data[start..self.pos.min(self.data.len())]
    }

    fn number(&mut self) -> Option<Object> {
        let start = self.pos;
        let mut end = start;
        let data = self.data;
        let mut negative = false;
        // Signs, possibly doubled by a sloppy writer.
        while let Some(&b) = data.get(end) {
            match b {
                b'-' => negative = !negative,
                b'+' => {}
                _ => break,
            }
            end += 1;
        }
        let digits = end;
        let mut int: i64 = 0;
        let mut overflow = false;
        while let Some(&b) = data.get(end) {
            if !b.is_ascii_digit() {
                break;
            }
            match int
                .checked_mul(10)
                .and_then(|v| v.checked_add(i64::from(b - b'0')))
            {
                Some(v) => int = v,
                None => overflow = true,
            }
            end += 1;
        }
        let whole = end > digits;
        let mut real = false;
        let mut frac = 0.0;
        let mut scale = 1.0;
        let mut fraction = false;
        if data.get(end) == Some(&b'.') {
            real = true;
            end += 1;
            while let Some(&b) = data.get(end) {
                if !b.is_ascii_digit() {
                    break;
                }
                scale *= 0.1;
                frac += f64::from(b - b'0') * scale;
                fraction = true;
                end += 1;
            }
        }
        if !whole && !fraction {
            return None;
        }
        // A number runs into a regular character only in a malformed file;
        // read what precedes it.
        self.pos = end;
        if real || overflow {
            let mut v = if overflow {
                std::str::from_utf8(&data[digits..end])
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0)
            } else {
                int as f64 + frac
            };
            if negative {
                v = -v;
            }
            Some(Object::Real(v))
        } else {
            Some(Object::Int(if negative { -int } else { int }))
        }
    }

    fn name(&mut self) -> Name {
        self.pos += 1;
        let start = self.pos;
        let mut bytes: Option<Vec<u8>> = None;
        while let Some(&b) = self.data.get(self.pos) {
            if is_white(b) || is_delimiter(b) {
                break;
            }
            if b == b'#'
                && let (Some(h), Some(l)) = (
                    self.data.get(self.pos + 1).copied().and_then(hex),
                    self.data.get(self.pos + 2).copied().and_then(hex),
                )
            {
                let out = bytes.get_or_insert_with(|| self.data[start..self.pos].to_vec());
                out.push(h << 4 | l);
                self.pos += 3;
                continue;
            }
            if let Some(out) = bytes.as_mut() {
                out.push(b);
            }
            self.pos += 1;
        }
        let raw = bytes.as_deref().unwrap_or(&self.data[start..self.pos]);
        Name(String::from_utf8_lossy(raw).into())
    }

    fn hex_string(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut high: Option<u8> = None;
        while let Some(&b) = self.data.get(self.pos) {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            if let Some(v) = hex(b) {
                match high.take() {
                    Some(h) => out.push(h << 4 | v),
                    None => high = Some(v),
                }
            }
        }
        if let Some(h) = high {
            out.push(h << 4);
        }
        out
    }

    fn literal_string(&mut self) -> Vec<u8> {
        self.pos += 1;
        let mut out = Vec::new();
        let mut depth = 1u32;
        let data = self.data;
        while let Some(&b) = data.get(self.pos) {
            self.pos += 1;
            match b {
                b'(' => {
                    depth += 1;
                    out.push(b);
                }
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(b);
                }
                b'\\' => {
                    let Some(&e) = data.get(self.pos) else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if data.get(self.pos) == Some(&b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut v = u32::from(e - b'0');
                            for _ in 0..2 {
                                match data.get(self.pos) {
                                    Some(&d @ b'0'..=b'7') => {
                                        v = v * 8 + u32::from(d - b'0');
                                        self.pos += 1;
                                    }
                                    _ => break,
                                }
                            }
                            out.push(v as u8);
                        }
                        other => out.push(other),
                    }
                }
                // An end of line in a string reads as a line feed.
                b'\r' => {
                    if data.get(self.pos) == Some(&b'\n') {
                        self.pos += 1;
                    }
                    out.push(b'\n');
                }
                _ => out.push(b),
            }
        }
        out
    }

    /// The next whole object: a number followed by a number and `R` reads as
    /// a reference. A keyword where an object belongs reads as `Null`
    /// without being consumed past.
    pub fn object(&mut self) -> Option<Object> {
        self.object_at(0)
    }

    fn object_at(&mut self, depth: u32) -> Option<Object> {
        let start = self.pos;
        let token = self.token()?;
        Some(match token {
            Token::Object(Object::Int(num)) => {
                // `n g R`?
                let save = self.pos;
                if num >= 0
                    && let Some(Token::Object(Object::Int(g))) = self.token()
                    && (0..=65535).contains(&g)
                    && let Some(Token::Keyword(b"R")) = self.token()
                {
                    return Some(Object::Ref(Ref {
                        num: num as u32,
                        generation: g as u16,
                    }));
                }
                self.pos = save;
                Object::Int(num)
            }
            Token::Object(o) => o,
            Token::ArrayStart => {
                let mut items = Vec::new();
                loop {
                    self.skip_white();
                    match self.peek() {
                        None => break,
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        _ => {}
                    }
                    if depth >= MAX_DEPTH {
                        return None;
                    }
                    let before = self.pos;
                    match self.object_at(depth + 1) {
                        Some(o) => items.push(o),
                        None => break,
                    }
                    if self.pos == before {
                        self.pos += 1;
                    }
                }
                Object::Array(items)
            }
            Token::DictStart => Object::Dict(self.dict_body(depth)?),
            Token::Keyword(word) => {
                // An object belongs here; a keyword does not. Leave it be.
                if matches!(word, b"endobj" | b"stream" | b"endstream" | b"obj") {
                    self.pos = start;
                }
                Object::Null
            }
            Token::ArrayEnd | Token::DictEnd | Token::BraceStart | Token::BraceEnd => Object::Null,
        })
    }

    /// A dictionary's entries up to its `>>`, the `<<` read.
    pub fn dict_body(&mut self, depth: u32) -> Option<Dict> {
        let mut entries = Vec::new();
        loop {
            self.skip_white();
            match self.peek() {
                None => break,
                Some(b'>') => {
                    self.pos += if self.data.get(self.pos + 1) == Some(&b'>') {
                        2
                    } else {
                        1
                    };
                    break;
                }
                Some(b'/') => {
                    let key = self.name();
                    self.skip_white();
                    if matches!(self.peek(), Some(b'>') | None) {
                        entries.push((key, Object::Null));
                        continue;
                    }
                    if depth >= MAX_DEPTH {
                        return None;
                    }
                    let before = self.pos;
                    let value = self.object_at(depth + 1).unwrap_or(Object::Null);
                    if self.pos == before {
                        // A keyword no value reads past: the dictionary is
                        // broken off.
                        entries.push((key, value));
                        break;
                    }
                    entries.push((key, value));
                }
                Some(_) => {
                    // A value with no key: skip it.
                    let before = self.pos;
                    let _ = self.object_at(depth + 1);
                    if self.pos == before {
                        break;
                    }
                }
            }
        }
        Some(Dict(entries))
    }
}

pub fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// The text a PDF text string holds: UTF-16 with its byte-order mark, UTF-8
/// with its own, or PDFDocEncoding.
pub fn text_string(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    bytes
        .iter()
        .map(|&b| crate::read::encoding::pdf_doc(b))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(src: &str) -> Object {
        Lexer::new(src.as_bytes(), 0).object().unwrap()
    }

    #[test]
    fn reads_the_object_kinds() {
        assert_eq!(one("42"), Object::Int(42));
        assert_eq!(one("-3.5"), Object::Real(-3.5));
        assert_eq!(one(".5"), Object::Real(0.5));
        assert_eq!(one("--2"), Object::Int(2));
        assert_eq!(one("(a\\(b\\)c\\101)"), Object::Str(b"a(b)cA".to_vec()));
        assert_eq!(one("(x(y)z)"), Object::Str(b"x(y)z".to_vec()));
        assert_eq!(one("<48 65 6c6C6>"), Object::Str(b"Hell`".to_vec()));
        assert_eq!(one("/A#20B"), Object::Name(Name("A B".into())));
        assert_eq!(
            one("12 0 R"),
            Object::Ref(Ref {
                num: 12,
                generation: 0
            })
        );
        assert_eq!(
            one("[1 2 R 3]"),
            Object::Array(vec![
                Object::Ref(Ref {
                    num: 1,
                    generation: 2
                }),
                Object::Int(3)
            ])
        );
        let d = one("<< /Type /Page /Kids [1 0 R] /N null /F 1.5 >>");
        let d = d.as_dict().unwrap();
        assert_eq!(d.name("Type"), Some("Page"));
        assert_eq!(d.num("F"), Some(1.5));
        assert_eq!(d.get("N"), Some(&Object::Null));
    }

    #[test]
    fn a_broken_dictionary_keeps_what_it_read() {
        let d = one("<< /A 1 /B endobj");
        assert_eq!(d.as_dict().unwrap().int("A"), Some(1));
    }

    #[test]
    fn text_strings_decode_their_encoding() {
        assert_eq!(text_string(&[0xfe, 0xff, 0, b'H', 0x4e, 0x2d]), "H中");
        assert_eq!(text_string(b"plain"), "plain");
    }
}
