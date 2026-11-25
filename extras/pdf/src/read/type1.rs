//! Embedded Type 1 font programs: the clear text's matrix and encoding, the
//! `eexec` section decrypted to its subroutines and charstrings, and each
//! charstring run to an outline — flex, hint replacement and accented
//! composites (`seac`) included.

use std::collections::HashMap;

use viso::render::{PathCmd, Point};

use super::encoding::Base;

/// A Type 1 font program, parsed.
pub struct Type1 {
    /// Glyph space to text space.
    pub matrix: [f32; 6],
    /// The program's own encoding: code to glyph name.
    pub encoding: HashMap<u8, Box<str>>,
    /// Whether the encoding is StandardEncoding.
    pub standard: bool,
    subrs: Vec<Vec<u8>>,
    glyphs: HashMap<Box<str>, Vec<u8>>,
}

/// The `eexec` decryption of `data` with key `r`, `skip` bytes dropped.
fn decrypt(data: &[u8], mut r: u16, skip: usize) -> Vec<u8> {
    let out: Vec<u8> = data
        .iter()
        .map(|&c| {
            let p = c ^ (r >> 8) as u8;
            r = (u16::from(c).wrapping_add(r))
                .wrapping_mul(52845)
                .wrapping_add(22719);
            p
        })
        .collect();
    out.into_iter().skip(skip).collect()
}

impl Type1 {
    /// Parse a `FontFile` stream: clear text, then the encrypted section,
    /// binary or hex.
    pub fn parse(data: &[u8]) -> Option<Type1> {
        // A PFB's segment headers, if they were kept.
        let data = strip_pfb(data);
        let split = super::document::find(&data, b"eexec")?;
        let clear = &data[..split];
        let mut body = &data[split + 5..];
        while let Some((&b, rest)) = body.split_first() {
            if super::syntax::is_white(b) {
                body = rest;
            } else {
                break;
            }
        }
        let hex = body.len() >= 4 && body[..4].iter().all(|b| b.is_ascii_hexdigit());
        let binary: Vec<u8> = if hex {
            let mut out = Vec::with_capacity(body.len() / 2);
            let mut high = None;
            for &b in body {
                if let Some(v) = super::syntax::hex(b) {
                    match high.take() {
                        Some(h) => out.push(h << 4 | v),
                        None => high = Some(v),
                    }
                } else if !super::syntax::is_white(b) {
                    break;
                }
            }
            out
        } else {
            body.to_vec()
        };
        let private = decrypt(&binary, 55665, 4);

        let mut font = Type1 {
            matrix: [0.001, 0.0, 0.0, 0.001, 0.0, 0.0],
            encoding: HashMap::new(),
            standard: false,
            subrs: Vec::new(),
            glyphs: HashMap::new(),
        };
        font.clear_text(clear);
        let len_iv = number_after(&private, b"/lenIV").map_or(4, |n| n.max(0) as usize);
        font.subrs = subrs(&private, len_iv);
        font.glyphs = charstrings(&private, len_iv);
        (!font.glyphs.is_empty()).then_some(font)
    }

    fn clear_text(&mut self, clear: &[u8]) {
        if let Some(at) = super::document::find(clear, b"/FontMatrix") {
            let mut lex = super::syntax::Lexer::new(clear, at + 11);
            if let Some(super::syntax::Object::Array(a)) = lex.object() {
                let m: Vec<f32> = a.iter().filter_map(|o| o.as_f32()).collect();
                if m.len() == 6 {
                    self.matrix = [m[0], m[1], m[2], m[3], m[4], m[5]];
                }
            }
        }
        let Some(at) = super::document::find(clear, b"/Encoding") else {
            return;
        };
        let rest = &clear[at + 9..];
        let head = &rest[..rest.len().min(40)];
        if super::document::find(head, b"StandardEncoding").is_some() {
            self.standard = true;
            for code in 0..=255u8 {
                if let Some(name) = Base::Standard.name(code) {
                    self.encoding.insert(code, name.into());
                }
            }
            return;
        }
        // `dup <code> /<name> put`, up to the `readonly def` closing it.
        let end = super::document::find(rest, b"readonly def")
            .or_else(|| super::document::find(rest, b" def"))
            .unwrap_or(rest.len());
        let mut lex = super::syntax::Lexer::new(&rest[..end], 0);
        let mut code: Option<i64> = None;
        while let Some(t) = lex.token() {
            match t {
                super::syntax::Token::Object(super::syntax::Object::Int(n)) => code = Some(n),
                super::syntax::Token::Object(super::syntax::Object::Name(n)) => {
                    if let Some(c) = code.take()
                        && (0..=255).contains(&c)
                    {
                        self.encoding.insert(c as u8, n.0);
                    }
                }
                _ => {}
            }
        }
    }

    /// Glyph `name`'s outline in glyph space, and its advance.
    pub fn outline(&self, name: &str) -> Option<(Vec<PathCmd>, f32)> {
        let code = self
            .glyphs
            .get(name)
            .or_else(|| self.glyphs.get(".notdef"))?;
        let mut run = Run {
            font: self,
            path: Vec::new(),
            stack: Vec::with_capacity(24),
            ps: Vec::new(),
            x: 0.0,
            y: 0.0,
            sbx: 0.0,
            width: 0.0,
            flex: None,
            open: false,
            depth: 0,
            done: false,
        };
        run.exec(code);
        run.close();
        Some((run.path, run.width))
    }
}

/// A PFB file's data without its segment headers.
fn strip_pfb(data: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    if data.first() != Some(&0x80) {
        return std::borrow::Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i + 6 <= data.len() && data[i] == 0x80 {
        let kind = data[i + 1];
        if kind == 3 {
            break;
        }
        let len = u32::from_le_bytes(data[i + 2..i + 6].try_into().unwrap()) as usize;
        let start = i + 6;
        let end = (start + len).min(data.len());
        out.extend_from_slice(&data[start..end]);
        i = end;
    }
    std::borrow::Cow::Owned(out)
}

fn number_after(data: &[u8], key: &[u8]) -> Option<i64> {
    let at = super::document::find(data, key)?;
    super::syntax::Lexer::new(data, at + key.len())
        .object()?
        .as_i64()
}

/// The binary after an `RD` (or `-|`) token: `len` bytes past one space.
fn binary_after<'a>(
    data: &'a [u8],
    lex: &mut super::syntax::Lexer<'a>,
    len: usize,
) -> Option<&'a [u8]> {
    // The token itself.
    let _ = lex.word();
    let start = lex.pos + 1;
    let end = start.checked_add(len)?;
    let bytes = data.get(start..end)?;
    lex.pos = end;
    Some(bytes)
}

fn subrs(private: &[u8], len_iv: usize) -> Vec<Vec<u8>> {
    let Some(at) = super::document::find(private, b"/Subrs") else {
        return Vec::new();
    };
    let mut lex = super::syntax::Lexer::new(private, at + 6);
    let count = lex
        .object()
        .and_then(|o| o.as_i64())
        .unwrap_or(0)
        .clamp(0, 65536) as usize;
    let mut out = vec![Vec::new(); count];
    // `array`, then `dup <i> <len> RD <bytes> NP` until the entries stop.
    lex.skip_white();
    let mut first = lex.word();
    if first == b"array" {
        lex.skip_white();
        first = lex.word();
    }
    let mut word = first;
    loop {
        if word != b"dup" {
            break;
        }
        let (Some(i), Some(len)) = (
            lex.object().and_then(|o| o.as_i64()),
            lex.object().and_then(|o| o.as_i64()),
        ) else {
            break;
        };
        lex.skip_white();
        let Some(bytes) = binary_after(private, &mut lex, len.max(0) as usize) else {
            break;
        };
        if let Some(slot) = usize::try_from(i).ok().and_then(|i| out.get_mut(i)) {
            *slot = decrypt(bytes, 4330, len_iv);
        }
        // `NP`, `|` or `noaccess put`.
        lex.skip_white();
        let w = lex.word();
        if w == b"noaccess" {
            lex.skip_white();
            let _ = lex.word();
        }
        lex.skip_white();
        word = lex.word();
    }
    out
}

fn charstrings(private: &[u8], len_iv: usize) -> HashMap<Box<str>, Vec<u8>> {
    let mut out = HashMap::new();
    let Some(at) = super::document::find(private, b"/CharStrings") else {
        return out;
    };
    let mut lex = super::syntax::Lexer::new(private, at + 12);
    // To the `begin` of the dictionary.
    loop {
        lex.skip_white();
        if lex.at_end() {
            return out;
        }
        if lex.word() == b"begin" {
            break;
        }
    }
    // `/<name> <len> RD <bytes> ND`, until `end`.
    loop {
        lex.skip_white();
        if lex.peek() != Some(b'/') {
            break;
        }
        let Some(super::syntax::Object::Name(name)) = lex.object() else {
            break;
        };
        let Some(len) = lex.object().and_then(|o| o.as_i64()) else {
            break;
        };
        lex.skip_white();
        let Some(bytes) = binary_after(private, &mut lex, len.max(0) as usize) else {
            break;
        };
        out.insert(name.0, decrypt(bytes, 4330, len_iv));
        lex.skip_white();
        let w = lex.word();
        if w == b"noaccess" {
            lex.skip_white();
            let _ = lex.word();
        }
    }
    out
}

/// A charstring run: its outline so far and the interpreter's state.
struct Run<'a> {
    font: &'a Type1,
    path: Vec<PathCmd>,
    stack: Vec<f32>,
    /// The PostScript stack `callothersubr` leaves for `pop`.
    ps: Vec<f32>,
    x: f32,
    y: f32,
    sbx: f32,
    width: f32,
    /// The points a flex collects, while one runs.
    flex: Option<Vec<Point>>,
    open: bool,
    depth: u32,
    done: bool,
}

impl Run<'_> {
    fn close(&mut self) {
        if self.open {
            self.path.push(PathCmd::Close);
            self.open = false;
        }
    }

    fn move_to(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        if let Some(points) = &mut self.flex {
            points.push(Point::new(self.x, self.y));
            return;
        }
        self.close();
        self.path.push(PathCmd::MoveTo(Point::new(self.x, self.y)));
    }

    fn line_to(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.ensure_open();
        self.path.push(PathCmd::LineTo(Point::new(self.x, self.y)));
    }

    fn curve_to(&mut self, d: [f32; 6]) {
        let p1 = Point::new(self.x + d[0], self.y + d[1]);
        let p2 = Point::new(p1.x + d[2], p1.y + d[3]);
        let p3 = Point::new(p2.x + d[4], p2.y + d[5]);
        self.x = p3.x;
        self.y = p3.y;
        self.ensure_open();
        self.path.push(PathCmd::CubicTo(p1, p2, p3));
    }

    fn ensure_open(&mut self) {
        if !self.open {
            // A drawing command with no move: from the current point.
            if !matches!(self.path.last(), Some(PathCmd::MoveTo(_))) {
                self.path.push(PathCmd::MoveTo(Point::new(self.x, self.y)));
            }
            self.open = true;
        }
    }

    fn exec(&mut self, code: &[u8]) {
        if self.depth > 10 {
            return;
        }
        self.depth += 1;
        let mut i = 0;
        while i < code.len() && !self.done {
            let v = code[i];
            i += 1;
            match v {
                32..=246 => self.stack.push(f32::from(v) - 139.0),
                247..=250 => {
                    let w = f32::from(*code.get(i).unwrap_or(&0));
                    i += 1;
                    self.stack.push((f32::from(v) - 247.0) * 256.0 + w + 108.0);
                }
                251..=254 => {
                    let w = f32::from(*code.get(i).unwrap_or(&0));
                    i += 1;
                    self.stack.push(-(f32::from(v) - 251.0) * 256.0 - w - 108.0);
                }
                255 => {
                    let Some(b) = code.get(i..i + 4) else { break };
                    i += 4;
                    self.stack
                        .push(i32::from_be_bytes(b.try_into().unwrap()) as f32);
                }
                12 => {
                    let e = *code.get(i).unwrap_or(&0);
                    i += 1;
                    self.escape(e);
                }
                _ => self.command(v),
            }
        }
        self.depth -= 1;
    }

    fn arg(&self, i: usize) -> f32 {
        self.stack.get(i).copied().unwrap_or(0.0)
    }

    fn command(&mut self, v: u8) {
        let s = &self.stack;
        let a = |i: usize| s.get(i).copied().unwrap_or(0.0);
        match v {
            // hsbw
            13 => {
                self.sbx = a(0);
                self.x = a(0);
                self.y = 0.0;
                self.width = a(1);
            }
            // rlineto, hlineto, vlineto
            5 => {
                let (dx, dy) = (a(0), a(1));
                self.line_to(dx, dy);
            }
            6 => {
                let dx = a(0);
                self.line_to(dx, 0.0);
            }
            7 => {
                let dy = a(0);
                self.line_to(0.0, dy);
            }
            // rrcurveto, vhcurveto, hvcurveto
            8 => {
                let d = [a(0), a(1), a(2), a(3), a(4), a(5)];
                self.curve_to(d);
            }
            30 => {
                let d = [0.0, a(0), a(1), a(2), a(3), 0.0];
                self.curve_to(d);
            }
            31 => {
                let d = [a(0), 0.0, a(1), a(2), 0.0, a(3)];
                self.curve_to(d);
            }
            // rmoveto, hmoveto, vmoveto
            21 => {
                let (dx, dy) = (a(0), a(1));
                self.move_to(dx, dy);
            }
            22 => {
                let dx = a(0);
                self.move_to(dx, 0.0);
            }
            4 => {
                let dy = a(0);
                self.move_to(0.0, dy);
            }
            // closepath
            9 => self.close(),
            // callsubr
            10 => {
                let Some(n) = self.stack.pop() else { return };
                let font = self.font;
                if let Some(subr) = font.subrs.get(n as usize) {
                    self.exec(subr);
                }
                return;
            }
            // return
            11 => return,
            // endchar
            14 => {
                self.close();
                self.done = true;
            }
            // hstem, vstem: hints, unused.
            1 | 3 => {}
            _ => {}
        }
        self.stack.clear();
    }

    fn escape(&mut self, e: u8) {
        match e {
            // sbw
            7 => {
                self.sbx = self.arg(0);
                self.x = self.arg(0);
                self.y = self.arg(1);
                self.width = self.arg(2);
            }
            // div
            12 => {
                let b = self.stack.pop().unwrap_or(1.0);
                let a = self.stack.pop().unwrap_or(0.0);
                self.stack.push(if b != 0.0 { a / b } else { 0.0 });
                return;
            }
            // callothersubr
            16 => {
                let other = self.stack.pop().unwrap_or(0.0) as i32;
                let n = (self.stack.pop().unwrap_or(0.0).max(0.0) as usize).min(self.stack.len());
                let args: Vec<f32> = self.stack.split_off(self.stack.len() - n);
                match other {
                    // Flex ends: two curves through its points; the end
                    // point goes back for `setcurrentpoint`.
                    0 => {
                        if let Some(points) = self.flex.take()
                            && points.len() >= 7
                        {
                            self.ensure_open();
                            self.path
                                .push(PathCmd::CubicTo(points[1], points[2], points[3]));
                            self.path
                                .push(PathCmd::CubicTo(points[4], points[5], points[6]));
                            self.x = points[6].x;
                            self.y = points[6].y;
                        }
                        let end = (
                            args.get(1).copied().unwrap_or(self.x),
                            args.get(2).copied().unwrap_or(self.y),
                        );
                        self.ps = vec![end.1, end.0];
                    }
                    1 => {
                        self.flex = Some(Vec::with_capacity(7));
                        self.ps.clear();
                    }
                    2 => self.ps.clear(),
                    // Hint replacement: the subroutine number back.
                    3 => self.ps = vec![3.0],
                    _ => self.ps = args.into_iter().rev().collect(),
                }
                return;
            }
            // pop
            17 => {
                let v = self.ps.pop().unwrap_or(0.0);
                self.stack.push(v);
                return;
            }
            // setcurrentpoint
            33 => {
                self.x = self.arg(0);
                self.y = self.arg(1);
            }
            // seac: the base glyph, then the accent moved into place.
            6 => {
                let (asb, adx, ady) = (self.arg(0), self.arg(1), self.arg(2));
                let (bchar, achar) = (self.arg(3) as u8, self.arg(4) as u8);
                let width = self.width;
                let sbx = self.sbx;
                self.close();
                for (code, dx, dy) in [(bchar, 0.0, 0.0), (achar, sbx - asb + adx, ady)] {
                    let Some(name) = Base::Standard.name(code) else {
                        continue;
                    };
                    if let Some((outline, _)) = self.font.outline(name) {
                        self.path
                            .extend(outline.into_iter().map(|c| shift(c, dx, dy)));
                    }
                }
                self.width = width;
                self.done = true;
            }
            // dotsection, vstem3, hstem3: hints.
            _ => {}
        }
        self.stack.clear();
    }
}

fn shift(cmd: PathCmd, dx: f32, dy: f32) -> PathCmd {
    let t = |p: Point| Point::new(p.x + dx, p.y + dy);
    match cmd {
        PathCmd::MoveTo(p) => PathCmd::MoveTo(t(p)),
        PathCmd::LineTo(p) => PathCmd::LineTo(t(p)),
        PathCmd::QuadTo(c, p) => PathCmd::QuadTo(t(c), t(p)),
        PathCmd::CubicTo(a, b, p) => PathCmd::CubicTo(t(a), t(b), t(p)),
        PathCmd::Close => PathCmd::Close,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encrypt `plain` as `eexec` does, with `skip` leading bytes.
    fn encrypt(plain: &[u8], mut r: u16, skip: usize) -> Vec<u8> {
        let mut data = vec![0u8; skip];
        data.extend_from_slice(plain);
        data.iter()
            .map(|&p| {
                let c = p ^ (r >> 8) as u8;
                r = (u16::from(c).wrapping_add(r))
                    .wrapping_mul(52845)
                    .wrapping_add(22719);
                c
            })
            .collect()
    }

    fn num(v: i32) -> Vec<u8> {
        match v {
            -107..=107 => vec![(v + 139) as u8],
            108..=1131 => {
                let v = v - 108;
                vec![(v / 256 + 247) as u8, (v % 256) as u8]
            }
            _ => {
                let mut out = vec![255];
                out.extend_from_slice(&v.to_be_bytes());
                out
            }
        }
    }

    /// A square glyph: hsbw 50 600, the square its subroutine 0 draws,
    /// endchar.
    fn square() -> Vec<u8> {
        let mut cs = Vec::new();
        cs.extend(num(50));
        cs.extend(num(600));
        cs.push(13);
        cs.extend(num(0));
        cs.push(10);
        cs.push(14);
        cs
    }

    /// A 500-unit square, then return.
    fn subr() -> Vec<u8> {
        let mut cs = Vec::new();
        cs.extend(num(0));
        cs.extend(num(0));
        cs.push(21);
        cs.extend(num(500));
        cs.push(6);
        cs.extend(num(500));
        cs.push(7);
        cs.extend(num(-500));
        cs.push(6);
        cs.push(9);
        cs.push(11);
        cs
    }

    fn program() -> Vec<u8> {
        let cs = encrypt(&square(), 4330, 4);
        let sub = encrypt(&subr(), 4330, 4);
        let mut private =
            b"dup /Private 8 dict dup begin /lenIV 4 def /Subrs 1 array\ndup 0 ".to_vec();
        private.extend(format!("{} RD ", sub.len()).bytes());
        private.extend(&sub);
        private.extend(b" NP\nND\n/CharStrings 2 dict dup begin\n/square ");
        private.extend(format!("{} RD ", cs.len()).bytes());
        private.extend(&cs);
        private.extend(b" ND\nend end");
        let mut data = b"%!PS-AdobeFont-1.0: Test\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding 256 array\ndup 65 /square put\nreadonly def\ncurrentfile eexec\n".to_vec();
        data.extend(encrypt(&private, 55665, 4));
        data
    }

    #[test]
    fn a_program_parses_and_outlines() {
        let font = Type1::parse(&program()).expect("parses");
        assert_eq!(font.encoding.get(&65).map(|n| &**n), Some("square"));
        let (path, width) = font.outline("square").unwrap();
        assert_eq!(width, 600.0);
        assert_eq!(path.first(), Some(&PathCmd::MoveTo(Point::new(50.0, 0.0))));
        assert!(path.contains(&PathCmd::LineTo(Point::new(550.0, 500.0))));
        assert_eq!(path.last(), Some(&PathCmd::Close));
    }
}
