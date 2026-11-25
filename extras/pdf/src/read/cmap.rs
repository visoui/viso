//! CMaps: how a composite font's codes are cut from a string and map to CIDs
//! (code space ranges, `cidrange`, `cidchar`, the Identity CMaps), and how a
//! font's codes map to text (`ToUnicode`: `bfchar` and `bfrange`).

use std::collections::HashMap;

use super::syntax::{Lexer, Object, Token};

/// A code space range: codes of `len` bytes from `lo` to `hi`, byte by
/// byte.
#[derive(Debug, Clone, Copy)]
struct Space {
    len: u8,
    lo: [u8; 4],
    hi: [u8; 4],
}

/// A CMap: its code space and what each code maps to.
#[derive(Debug, Clone, Default)]
pub struct CMap {
    spaces: Vec<Space>,
    /// Ranges of codes to CIDs: `(lo, hi, len, first cid)`.
    cid_ranges: Vec<(u32, u32, u8, u32)>,
    /// Codes to text, one by one.
    chars: HashMap<(u32, u8), Box<str>>,
    /// Ranges of codes to text: `(lo, hi, len, text of lo)`, each next
    /// code's text the last character advanced; or each its own.
    text_ranges: Vec<(u32, u32, u8, RangeText)>,
    /// Writing mode: vertical.
    pub vertical: bool,
}

#[derive(Debug, Clone)]
enum RangeText {
    Run(Vec<u16>),
    Each(Vec<Box<str>>),
}

impl CMap {
    /// The Identity CMap: two-byte codes, each its own CID.
    pub fn identity(vertical: bool) -> CMap {
        CMap {
            spaces: vec![Space {
                len: 2,
                lo: [0; 4],
                hi: [0xff, 0xff, 0, 0],
            }],
            cid_ranges: vec![(0, 0xffff, 2, 0)],
            vertical,
            ..CMap::default()
        }
    }

    /// Parse a CMap's text; `usecmap` of an Identity CMap is followed.
    pub fn parse(data: &[u8]) -> CMap {
        let mut cmap = CMap::default();
        let mut lex = Lexer::new(data, 0);
        let mut operands: Vec<Object> = Vec::new();
        while let Some(token) = lex.token() {
            match token {
                Token::Object(o) => {
                    operands.push(o);
                    continue;
                }
                Token::ArrayStart => {
                    lex.pos -= 1;
                    if let Some(o) = lex.object() {
                        operands.push(o);
                    }
                    continue;
                }
                Token::DictStart => {
                    let _ = lex.dict_body(0);
                    operands.clear();
                    continue;
                }
                Token::Keyword(word) => match word {
                    b"begincodespacerange" => cmap.code_spaces(&mut lex),
                    b"beginbfchar" => cmap.bf_chars(&mut lex),
                    b"beginbfrange" => cmap.bf_ranges(&mut lex),
                    b"begincidchar" => cmap.cid_chars(&mut lex),
                    b"begincidrange" => cmap.cid_range_list(&mut lex),
                    b"usecmap" => {
                        if let Some(Object::Name(n)) = operands.last()
                            && n.as_str().starts_with("Identity")
                        {
                            let base = CMap::identity(n.as_str().ends_with('V'));
                            cmap.spaces.extend(base.spaces);
                            cmap.cid_ranges.extend(base.cid_ranges);
                        }
                    }
                    b"def" => {
                        if let [Object::Name(k), Object::Int(v)] = operands.as_slice()
                            && k.as_str() == "WMode"
                        {
                            cmap.vertical = *v == 1;
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
            operands.clear();
        }
        cmap
    }

    /// The `n` entries before `end…` as objects.
    fn entries(lex: &mut Lexer<'_>) -> Vec<Object> {
        let mut out = Vec::new();
        loop {
            lex.skip_white();
            if lex.at_end() {
                break;
            }
            if lex.data[lex.pos..].starts_with(b"end") {
                let _ = lex.token();
                break;
            }
            let before = lex.pos;
            match lex.object() {
                Some(o) => out.push(o),
                None => break,
            }
            if lex.pos == before {
                lex.pos += 1;
            }
        }
        out
    }

    fn code_spaces(&mut self, lex: &mut Lexer<'_>) {
        for pair in Self::entries(lex).as_chunks::<2>().0 {
            let (Some(lo), Some(hi)) = (pair[0].as_str(), pair[1].as_str()) else {
                continue;
            };
            let len = lo.len().clamp(1, 4);
            let mut space = Space {
                len: len as u8,
                lo: [0; 4],
                hi: [0; 4],
            };
            space.lo[..len].copy_from_slice(&lo[..len]);
            space.hi[..len.min(hi.len())].copy_from_slice(&hi[..len.min(hi.len())]);
            self.spaces.push(space);
        }
    }

    fn bf_chars(&mut self, lex: &mut Lexer<'_>) {
        for pair in Self::entries(lex).as_chunks::<2>().0 {
            let (Some(src), Some(dst)) = (pair[0].as_str(), pair[1].as_str()) else {
                continue;
            };
            let Some((code, len)) = code_of(src) else {
                continue;
            };
            self.chars.insert((code, len), utf16(dst).into());
        }
    }

    fn bf_ranges(&mut self, lex: &mut Lexer<'_>) {
        for triple in Self::entries(lex).as_chunks::<3>().0 {
            let (Some(lo), Some(hi)) = (triple[0].as_str(), triple[1].as_str()) else {
                continue;
            };
            let (Some((lo, len)), Some((hi, _))) = (code_of(lo), code_of(hi)) else {
                continue;
            };
            if hi < lo {
                continue;
            }
            let text = match &triple[2] {
                Object::Str(s) => RangeText::Run(
                    s.chunks(2)
                        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
                        .collect(),
                ),
                Object::Array(a) => RangeText::Each(
                    a.iter()
                        .map(|o| utf16(o.as_str().unwrap_or_default()).into())
                        .collect(),
                ),
                _ => continue,
            };
            self.text_ranges.push((lo, hi, len, text));
        }
    }

    fn cid_chars(&mut self, lex: &mut Lexer<'_>) {
        for pair in Self::entries(lex).as_chunks::<2>().0 {
            let (Some(src), Some(cid)) = (pair[0].as_str(), pair[1].as_i64()) else {
                continue;
            };
            let Some((code, len)) = code_of(src) else {
                continue;
            };
            self.cid_ranges.push((code, code, len, cid.max(0) as u32));
        }
    }

    fn cid_range_list(&mut self, lex: &mut Lexer<'_>) {
        for triple in Self::entries(lex).as_chunks::<3>().0 {
            let (Some(lo), Some(hi), Some(cid)) =
                (triple[0].as_str(), triple[1].as_str(), triple[2].as_i64())
            else {
                continue;
            };
            let (Some((lo, len)), Some((hi, _))) = (code_of(lo), code_of(hi)) else {
                continue;
            };
            self.cid_ranges.push((lo, hi, len, cid.max(0) as u32));
        }
    }

    /// Whether it says how long its codes are.
    pub fn has_spaces(&self) -> bool {
        !self.spaces.is_empty()
    }

    /// The next code of `bytes`: its value and length. A string the code
    /// space does not cover gives up a byte at a time.
    pub fn next_code(&self, bytes: &[u8]) -> (u32, usize) {
        if self.spaces.is_empty() {
            return (u32::from(bytes[0]), 1);
        }
        for len in 1..=4usize {
            if len > bytes.len() {
                break;
            }
            let hit = self.spaces.iter().any(|s| {
                usize::from(s.len) == len
                    && (0..len).all(|i| bytes[i] >= s.lo[i] && bytes[i] <= s.hi[i])
            });
            if hit {
                let code = bytes[..len]
                    .iter()
                    .fold(0u32, |v, &b| v << 8 | u32::from(b));
                return (code, len);
            }
        }
        // Outside the code space: the length of the shortest space.
        let len = self
            .spaces
            .iter()
            .map(|s| usize::from(s.len))
            .min()
            .unwrap_or(1)
            .min(bytes.len());
        let code = bytes[..len]
            .iter()
            .fold(0u32, |v, &b| v << 8 | u32::from(b));
        (code, len)
    }

    /// The CID code `code` of `len` bytes maps to, `None` where none does.
    pub fn cid(&self, code: u32, len: usize) -> Option<u32> {
        // Later entries override earlier ones, as a CMap's own follow its
        // `usecmap`'s.
        self.cid_ranges
            .iter()
            .rev()
            .find(|&&(lo, hi, l, _)| usize::from(l) == len && (lo..=hi).contains(&code))
            .map(|&(lo, _, _, cid)| cid + (code - lo))
    }

    /// The text code `code` of `len` bytes shows.
    pub fn text(&self, code: u32, len: usize) -> Option<String> {
        if let Some(t) = self.chars.get(&(code, len as u8)) {
            return Some(t.to_string());
        }
        // A writer may give a code's length wrong; match by value too.
        let ranges = self
            .text_ranges
            .iter()
            .filter(|(lo, hi, _, _)| (*lo..=*hi).contains(&code));
        let mut best = None;
        for (lo, _, l, text) in ranges {
            let exact = usize::from(*l) == len;
            let t = match text {
                RangeText::Run(units) => {
                    let mut units = units.clone();
                    if let Some(last) = units.last_mut() {
                        *last = last.wrapping_add((code - lo) as u16);
                    }
                    String::from_utf16_lossy(&units)
                }
                RangeText::Each(each) => match each.get((code - lo) as usize) {
                    Some(t) => t.to_string(),
                    None => continue,
                },
            };
            if exact {
                return Some(t);
            }
            best.get_or_insert(t);
        }
        best.or_else(|| {
            self.chars
                .iter()
                .find(|((c, _), _)| *c == code)
                .map(|(_, t)| t.to_string())
        })
    }

    /// Whether it maps any text.
    pub fn maps_text(&self) -> bool {
        !self.chars.is_empty() || !self.text_ranges.is_empty()
    }
}

fn code_of(bytes: &[u8]) -> Option<(u32, u8)> {
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }
    Some((
        bytes.iter().fold(0u32, |v, &b| v << 8 | u32::from(b)),
        bytes.len() as u8,
    ))
}

fn utf16(bytes: &[u8]) -> String {
    if bytes.len() == 1 {
        return char::from(bytes[0]).to_string();
    }
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]))
        .collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_to_unicode_maps_chars_and_ranges() {
        let cmap = CMap::parse(
            b"/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
              1 begincodespacerange <00> <FF> endcodespacerange\n\
              2 beginbfchar <03> <0041> <04> <00660069> endbfchar\n\
              1 beginbfrange <10> <12> <0061> endbfrange\n\
              1 beginbfrange <20> <21> [<0058> <0059>] endbfrange\n\
              endcmap CMapName currentdict /CMap defineresource pop end end",
        );
        assert_eq!(cmap.text(3, 1).as_deref(), Some("A"));
        assert_eq!(cmap.text(4, 1).as_deref(), Some("fi"));
        assert_eq!(cmap.text(0x11, 1).as_deref(), Some("b"));
        assert_eq!(cmap.text(0x21, 1).as_deref(), Some("Y"));
        assert_eq!(cmap.next_code(&[0x41, 0x42]), (0x41, 1));
    }

    #[test]
    fn an_encoding_cmap_cuts_mixed_lengths() {
        let cmap = CMap::parse(
            b"2 begincodespacerange <00> <80> <8140> <FEFE> endcodespacerange\n\
              1 begincidrange <8140> <817E> 633 endcidrange\n\
              1 begincidchar <41> 34 endcidchar",
        );
        assert_eq!(cmap.next_code(&[0x41, 0x81, 0x41]), (0x41, 1));
        assert_eq!(cmap.next_code(&[0x81, 0x41]), (0x8141, 2));
        assert_eq!(cmap.cid(0x8141, 2), Some(634));
        assert_eq!(cmap.cid(0x41, 1), Some(34));
        let identity = CMap::identity(false);
        assert_eq!(identity.next_code(&[0x12, 0x34]), (0x1234, 2));
        assert_eq!(identity.cid(0x1234, 2), Some(0x1234));
    }
}
