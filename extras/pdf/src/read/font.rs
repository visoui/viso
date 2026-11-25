//! Fonts as a page uses them: how its strings cut into codes, how wide each
//! code advances, what text it shows, and the outline it draws — from the
//! embedded program (TrueType, OpenType, CFF, Type 1), from a face standing
//! in for one not embedded, or, for a Type 3 font, the procedure the page
//! runs for each glyph.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use viso::render::{PathCmd, Point};

use super::cmap::CMap;
use super::document::Document;
use super::encoding::{self, Base};
use super::substitute::{Family, Substitutes};
use super::syntax::{Dict, Object};
use super::type1::Type1;

/// What sort of font it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Simple,
    Type3,
    Composite,
}

/// A Type 3 font's glyph procedures and what they draw with.
pub struct Type3 {
    /// Glyph names to their procedures (streams).
    pub procs: HashMap<Box<str>, Object>,
    pub resources: Option<Object>,
    /// Glyph space to text space.
    pub matrix: [f32; 6],
}

/// How codes find their glyphs in a program.
enum GlyphMap {
    /// A simple font's 256 codes, each to its glyph.
    Codes(Box<[Option<u16>; 256]>),
    /// Each CID its own glyph.
    Identity,
    /// CIDs to glyphs by table.
    Table(Vec<u16>),
    /// CIDs to glyphs, a CID-keyed CFF's charset.
    Cids(HashMap<u32, u16>),
    /// A face standing in for a composite font: each code's glyph by the
    /// text it shows.
    ByText,
}

impl GlyphMap {
    fn glyph(&self, code: u32) -> Option<u16> {
        match self {
            GlyphMap::Codes(t) => t.get(code as usize).copied().flatten(),
            GlyphMap::Identity => u16::try_from(code).ok(),
            GlyphMap::Table(t) => t.get(code as usize).copied(),
            GlyphMap::Cids(m) => m.get(&code).copied(),
            GlyphMap::ByText => None,
        }
    }
}

/// A simple font's glyph name for each code, where its encoding names one.
type Names = Box<[Option<Box<str>>; 256]>;

/// The program drawing a font's glyphs.
enum Program {
    None,
    /// TrueType or OpenType: a collection's face `index`.
    Sfnt {
        data: Arc<[u8]>,
        index: u32,
        map: GlyphMap,
    },
    /// A bare CFF program.
    Cff {
        data: Arc<[u8]>,
        map: GlyphMap,
    },
    /// A Type 1 program, its glyphs by name.
    Type1 {
        font: Arc<Type1>,
        names: Box<[Option<Box<str>>; 256]>,
    },
}

/// How far each code advances, in text space at a font size of one.
enum Widths {
    Simple(Box<[f32; 256]>),
    Composite {
        default: f32,
        ranges: Vec<(u32, u32, f32)>,
    },
}

/// A font, loaded.
pub struct Font {
    pub kind: Kind,
    /// A composite font's code space and CIDs.
    cmap: Option<CMap>,
    /// Codes to text.
    to_unicode: Option<CMap>,
    /// A composite font's codes are its text, an UCS-2 CMap's.
    codes_are_text: bool,
    widths: Widths,
    /// A simple font's glyph names by code.
    names: Option<Box<[Option<Box<str>>; 256]>>,
    base: Option<Base>,
    program: Program,
    /// The reach above and below the baseline, in text space at size one.
    pub ascent: f32,
    pub descent: f32,
    pub vertical: bool,
    pub type3: Option<Type3>,
    outlines: Mutex<HashMap<u32, Option<Arc<[PathCmd]>>>>,
    /// Glyphs to text, from the program's own map, for a composite font
    /// with no map of its own.
    reverse: Mutex<Option<HashMap<u16, char>>>,
}

impl std::fmt::Debug for Font {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Font")
            .field("kind", &self.kind)
            .field("vertical", &self.vertical)
            .finish_non_exhaustive()
    }
}

/// Outlines collected from a program, mapped by a glyph-to-text-space
/// matrix.
struct Collect {
    m: [f32; 6],
    path: Vec<PathCmd>,
}

impl Collect {
    fn p(&self, x: f32, y: f32) -> Point {
        let m = &self.m;
        Point::new(m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }
}

impl ttf_parser::OutlineBuilder for Collect {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.path.push(PathCmd::MoveTo(p));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.path.push(PathCmd::LineTo(p));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, p) = (self.p(x1, y1), self.p(x, y));
        self.path.push(PathCmd::QuadTo(c, p));
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, p) = (self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        self.path.push(PathCmd::CubicTo(a, b, p));
    }
    fn close(&mut self) {
        self.path.push(PathCmd::Close);
    }
}

/// A font name without its subset tag (`ABCDEF+`).
fn strip_subset(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => rest,
        _ => name,
    }
}

/// What family, weight and slant stand in for a font named `name`.
fn family_of(
    name: &str,
    flags: i64,
    weight: Option<f64>,
    italic_angle: f64,
) -> (Family, bool, bool) {
    let lower = name.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let family =
        if flags & 1 != 0 || has(&["courier", "mono", "consol", "menlo", "typewriter", "code"]) {
            Family::Mono
        } else if has(&[
            "times",
            "serif",
            "roman",
            "georgia",
            "garamond",
            "minion",
            "palatino",
            "book",
            "cambria",
            "cmr",
            "nimbusrom",
        ]) && !has(&["sans"])
            || flags & 2 != 0 && !has(&["sans", "arial", "helvetica"])
        {
            Family::Serif
        } else {
            Family::Sans
        };
    let bold = has(&["bold", "black", "heavy", "semibold", "demi"])
        || weight.is_some_and(|w| w >= 600.0)
        || flags & (1 << 18) != 0;
    let italic = has(&["italic", "oblique"]) || italic_angle != 0.0 || flags & 64 != 0;
    (family, bold, italic)
}

impl Font {
    /// Load the font dictionary `dict`; fonts it does not embed are drawn
    /// in `subs`.
    pub fn load(doc: &Document, dict: &Dict, subs: &Substitutes) -> Font {
        match dict.name("Subtype") {
            Some("Type0") => Self::composite(doc, dict, subs),
            Some("Type3") => Self::type3(doc, dict),
            _ => Self::simple(doc, dict, subs),
        }
    }

    fn blank(kind: Kind) -> Font {
        Font {
            kind,
            cmap: None,
            to_unicode: None,
            codes_are_text: false,
            widths: Widths::Simple(Box::new([0.0; 256])),
            names: None,
            base: None,
            program: Program::None,
            ascent: 0.8,
            descent: -0.2,
            vertical: false,
            type3: None,
            outlines: Mutex::new(HashMap::new()),
            reverse: Mutex::new(None),
        }
    }

    fn to_unicode(doc: &Document, dict: &Dict) -> Option<CMap> {
        let v = doc.lookup(dict, "ToUnicode")?;
        let s = v.as_stream()?;
        let cmap = CMap::parse(&doc.decode(s).bytes);
        cmap.maps_text().then_some(cmap)
    }

    /// A simple font's code-to-name table: its base encoding, then the
    /// `Differences` over it. `None` for a base it leaves to the program.
    fn encoding(
        doc: &Document,
        dict: &Dict,
        builtin: Option<&HashMap<u8, Box<str>>>,
        default: Option<Base>,
    ) -> (Option<Names>, Option<Base>) {
        let enc = doc.lookup(dict, "Encoding");
        let (base, differences) = match enc.as_deref() {
            Some(Object::Name(n)) => (Base::named(n.as_str()), None),
            Some(Object::Dict(d)) => (
                d.name("BaseEncoding").and_then(Base::named),
                d.get("Differences")
                    .and_then(Object::as_array)
                    .map(<[Object]>::to_vec),
            ),
            _ => (None, None),
        };
        let mut names: Box<[Option<Box<str>>; 256]> = Box::new(std::array::from_fn(|_| None));
        let mut any = false;
        match (base, builtin) {
            (Some(b), _) => {
                for code in 0..=255u8 {
                    names[usize::from(code)] = b.name(code).map(Into::into);
                }
                any = true;
            }
            (None, Some(builtin)) => {
                for (&code, name) in builtin {
                    names[usize::from(code)] = Some(name.clone());
                }
                any = true;
            }
            (None, None) => {
                if let Some(b) = default {
                    for code in 0..=255u8 {
                        names[usize::from(code)] = b.name(code).map(Into::into);
                    }
                    any = true;
                }
            }
        }
        if let Some(diffs) = differences {
            let mut code = 0usize;
            for item in &diffs {
                match item {
                    Object::Int(n) => code = (*n).clamp(0, 255) as usize,
                    Object::Name(n) => {
                        if code < 256 {
                            names[code] = Some(n.0.clone());
                        }
                        code += 1;
                        any = true;
                    }
                    _ => {}
                }
            }
        }
        (any.then_some(names), base.or(default))
    }

    fn simple(doc: &Document, dict: &Dict, subs: &Substitutes) -> Font {
        let mut font = Font::blank(Kind::Simple);
        font.to_unicode = Self::to_unicode(doc, dict);
        let descriptor = doc.lookup(dict, "FontDescriptor");
        let desc = descriptor.as_deref().and_then(Object::as_dict);
        let flags = desc.and_then(|d| d.int("Flags")).unwrap_or(0);
        let symbolic = flags & 4 != 0 && flags & 32 == 0;
        let name = strip_subset(dict.name("BaseFont").unwrap_or_default()).to_string();
        let truetype = dict.name("Subtype") == Some("TrueType");

        // The embedded program.
        let file = |key: &str| -> Option<(Vec<u8>, Option<String>)> {
            let v = doc.lookup(desc?, key)?;
            let s = v.as_stream()?;
            Some((
                doc.decode(s).bytes,
                s.dict.name("Subtype").map(str::to_string),
            ))
        };
        let mut type1 = None;
        let mut sfnt = None;
        let mut cff = None;
        if let Some((bytes, _)) = file("FontFile") {
            type1 = Type1::parse(&bytes).map(Arc::new);
        } else if let Some((bytes, _)) = file("FontFile2") {
            sfnt = Some(Arc::<[u8]>::from(bytes));
        } else if let Some((bytes, sub)) = file("FontFile3") {
            if sub.as_deref() == Some("OpenType")
                || bytes.starts_with(b"OTTO")
                || bytes.starts_with(&[0, 1, 0, 0])
            {
                sfnt = Some(Arc::<[u8]>::from(bytes));
            } else {
                cff = Some(Arc::<[u8]>::from(bytes));
            }
        }
        let standard_symbol = matches!(name.as_str(), "Symbol" | "ZapfDingbats");

        // Code to glyph name, where the program goes by names.
        let builtin = type1.as_ref().filter(|t| !t.standard).map(|t| &t.encoding);
        let default =
            if truetype || standard_symbol || (symbolic && (type1.is_some() || cff.is_some())) {
                None
            } else {
                Some(Base::Standard)
            };
        let (names, base) = Self::encoding(doc, dict, builtin, default);
        font.names = names;
        font.base = base;

        let mut widths = [f32::NAN; 256];
        let first = dict.int("FirstChar").unwrap_or(0).clamp(0, 255) as usize;
        if let Some(w) = doc.lookup(dict, "Widths")
            && let Some(w) = w.as_array()
        {
            for (i, o) in w.iter().enumerate() {
                if let Some(slot) = widths.get_mut(first + i) {
                    *slot = doc.num(o).unwrap_or(0.0) as f32 / 1000.0;
                }
            }
        }
        let missing = desc
            .and_then(|d| d.num("MissingWidth"))
            .map(|w| w as f32 / 1000.0);

        if let Some(t) = type1 {
            let names = font
                .names
                .clone()
                .unwrap_or_else(|| Box::new(std::array::from_fn(|_| None)));
            for (code, slot) in widths.iter_mut().enumerate() {
                if slot.is_nan()
                    && let Some(name) = &names[code]
                    && let Some((_, w)) = t.outline(name)
                {
                    *slot = w * t.matrix[0];
                }
            }
            font.program = Program::Type1 { font: t, names };
        } else if let Some(data) = cff {
            if let Some(table) = ttf_parser::cff::Table::parse(&data) {
                let mut map: Box<[Option<u16>; 256]> = Box::new([None; 256]);
                let sx = table.matrix().sx;
                for code in 0..=255u8 {
                    let by_name = font
                        .names
                        .as_ref()
                        .and_then(|n| n[usize::from(code)].as_deref())
                        .and_then(|n| table.glyph_index_by_name(n));
                    let g = by_name.or_else(|| table.glyph_index(code)).map(|g| g.0);
                    map[usize::from(code)] = g;
                    let slot = &mut widths[usize::from(code)];
                    if slot.is_nan()
                        && let Some(g) = g
                        && let Some(w) = table.glyph_width(ttf_parser::GlyphId(g))
                    {
                        *slot = f32::from(w) * sx;
                    }
                }
                font.program = Program::Cff {
                    data,
                    map: GlyphMap::Codes(map),
                };
            }
        } else if let Some(data) = sfnt
            && let Some(map) = font.sfnt_codes(&data, 0, symbolic)
        {
            font.fill_sfnt_widths(&data, 0, &map, &mut widths);
            font.program = Program::Sfnt {
                data,
                index: 0,
                map: GlyphMap::Codes(map),
            };
        }
        if matches!(font.program, Program::None) {
            let (family, bold, italic) = family_of(
                &name,
                flags,
                desc.and_then(|d| d.num("FontWeight")),
                desc.and_then(|d| d.num("ItalicAngle")).unwrap_or(0.0),
            );
            if !standard_symbol && let Some(face) = subs.face(family, bold, italic) {
                let map = font.substitute_codes(&face.data, face.index);
                font.fill_sfnt_widths(&face.data, face.index, &map, &mut widths);
                font.program = Program::Sfnt {
                    data: Arc::clone(&face.data),
                    index: face.index,
                    map: GlyphMap::Codes(map),
                };
            }
        }
        let fallback = missing.unwrap_or(if name.contains("Courier") { 0.6 } else { 0.5 });
        for w in &mut widths {
            if w.is_nan() {
                *w = fallback;
            }
        }
        font.widths = Widths::Simple(Box::new(widths));
        font.metrics(desc);
        font
    }

    /// Ascent and descent from the descriptor, else the program's.
    fn metrics(&mut self, desc: Option<&Dict>) {
        let ascent = desc.and_then(|d| d.num("Ascent")).filter(|&a| a > 0.0);
        let descent = desc.and_then(|d| d.num("Descent")).filter(|&d| d < 0.0);
        if let (Some(a), Some(d)) = (ascent, descent) {
            self.ascent = (a / 1000.0) as f32;
            self.descent = (d / 1000.0) as f32;
            return;
        }
        if let Program::Sfnt { data, index, .. } = &self.program
            && let Ok(face) = ttf_parser::Face::parse(data, *index)
        {
            let upem = f32::from(face.units_per_em().max(1));
            self.ascent = f32::from(face.ascender()) / upem;
            self.descent = f32::from(face.descender()) / upem;
        }
    }

    /// The text a simple font's code shows by its encoding alone.
    fn code_text(&self, code: u8) -> Option<String> {
        if let Some(name) = self
            .names
            .as_ref()
            .and_then(|n| n[usize::from(code)].as_deref())
        {
            return encoding::text_of(name);
        }
        self.base
            .unwrap_or(Base::Standard)
            .char(code)
            .map(String::from)
    }

    /// A simple TrueType font's codes to glyphs: by name through the
    /// Unicode cmap where the encoding names them, else the symbol and Mac
    /// cmaps by code, else by the glyph names the font keeps, else the codes
    /// as glyphs.
    fn sfnt_codes(
        &self,
        data: &[u8],
        index: u32,
        symbolic: bool,
    ) -> Option<Box<[Option<u16>; 256]>> {
        let face = ttf_parser::Face::parse(data, index).ok()?;
        let cmap = face.tables().cmap;
        let sub = |pid: ttf_parser::PlatformId, eid: u16| {
            cmap.and_then(|c| {
                c.subtables
                    .into_iter()
                    .find(|s| s.platform_id == pid && s.encoding_id == eid)
            })
        };
        let unicode = sub(ttf_parser::PlatformId::Windows, 1)
            .or_else(|| sub(ttf_parser::PlatformId::Unicode, 3))
            .or_else(|| sub(ttf_parser::PlatformId::Unicode, 4));
        let symbol = sub(ttf_parser::PlatformId::Windows, 0);
        let mac = sub(ttf_parser::PlatformId::Macintosh, 0);
        let mut map: Box<[Option<u16>; 256]> = Box::new([None; 256]);
        for code in 0..=255u8 {
            let c = u32::from(code);
            let named = self
                .names
                .as_ref()
                .and_then(|n| n[usize::from(code)].as_deref());
            let via_text = || {
                let text = named
                    .and_then(encoding::text_of)
                    .or_else(|| (!symbolic).then(|| self.code_text(code)).flatten())?;
                let ch = text.chars().next()?;
                unicode.as_ref()?.glyph_index(u32::from(ch))
            };
            let g = if !symbolic || named.is_some() {
                via_text()
            } else {
                None
            }
            .or_else(|| {
                let s = symbol.as_ref()?;
                s.glyph_index(0xf000 | c)
                    .or_else(|| s.glyph_index(c))
                    .or_else(|| s.glyph_index(0xf100 | c))
                    .or_else(|| s.glyph_index(0xf200 | c))
            })
            .or_else(|| mac.as_ref()?.glyph_index(c))
            .or_else(|| face.glyph_index_by_name(named?))
            .or_else(via_text)
            .map(|g| g.0)
            .filter(|&g| g != 0)
            .or_else(|| {
                (cmap.is_none() && c < u32::from(face.number_of_glyphs())).then_some(code.into())
            });
            map[usize::from(code)] = g;
        }
        Some(map)
    }

    /// A face standing in: each code's glyph by the text it shows.
    fn substitute_codes(&self, data: &[u8], index: u32) -> Box<[Option<u16>; 256]> {
        let mut map: Box<[Option<u16>; 256]> = Box::new([None; 256]);
        let Ok(face) = ttf_parser::Face::parse(data, index) else {
            return map;
        };
        for code in 0..=255u8 {
            let text = self
                .to_unicode
                .as_ref()
                .and_then(|t| t.text(u32::from(code), 1))
                .or_else(|| self.code_text(code));
            map[usize::from(code)] = text
                .and_then(|t| t.chars().next())
                .and_then(|c| face.glyph_index(c))
                .map(|g| g.0);
        }
        map
    }

    fn fill_sfnt_widths(
        &self,
        data: &[u8],
        index: u32,
        map: &[Option<u16>; 256],
        widths: &mut [f32; 256],
    ) {
        let Ok(face) = ttf_parser::Face::parse(data, index) else {
            return;
        };
        let upem = f32::from(face.units_per_em().max(1));
        for (code, w) in widths.iter_mut().enumerate() {
            if w.is_nan()
                && let Some(g) = map[code]
                && let Some(a) = face.glyph_hor_advance(ttf_parser::GlyphId(g))
            {
                *w = f32::from(a) / upem;
            }
        }
    }

    fn type3(doc: &Document, dict: &Dict) -> Font {
        let mut font = Font::blank(Kind::Type3);
        font.to_unicode = Self::to_unicode(doc, dict);
        let matrix = doc
            .lookup(dict, "FontMatrix")
            .and_then(|m| {
                let a: Vec<f32> = m
                    .as_array()?
                    .iter()
                    .filter_map(|o| doc.num(o))
                    .map(|v| v as f32)
                    .collect();
                (a.len() == 6).then(|| [a[0], a[1], a[2], a[3], a[4], a[5]])
            })
            .unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        let (names, base) = Self::encoding(doc, dict, None, None);
        font.names = names;
        font.base = base;
        let mut widths = [0.0f32; 256];
        let first = dict.int("FirstChar").unwrap_or(0).clamp(0, 255) as usize;
        if let Some(w) = doc.lookup(dict, "Widths")
            && let Some(w) = w.as_array()
        {
            for (i, o) in w.iter().enumerate() {
                if let Some(slot) = widths.get_mut(first + i) {
                    *slot = doc.num(o).unwrap_or(0.0) as f32 * matrix[0];
                }
            }
        }
        font.widths = Widths::Simple(Box::new(widths));
        let mut procs = HashMap::new();
        if let Some(cp) = doc.lookup(dict, "CharProcs")
            && let Some(cp) = cp.as_dict()
        {
            for (k, v) in cp.iter() {
                procs.insert(Box::<str>::from(k), v.clone());
            }
        }
        if let Some(bbox) = doc.lookup(dict, "FontBBox")
            && let Some(b) = bbox.as_array()
        {
            let b: Vec<f32> = b
                .iter()
                .filter_map(|o| doc.num(o))
                .map(|v| v as f32)
                .collect();
            if b.len() == 4 && b[3] > b[1] {
                font.ascent = b[3] * matrix[3];
                font.descent = b[1] * matrix[3];
            }
        }
        font.type3 = Some(Type3 {
            procs,
            resources: dict.get("Resources").cloned(),
            matrix,
        });
        font
    }

    fn composite(doc: &Document, dict: &Dict, subs: &Substitutes) -> Font {
        let mut font = Font::blank(Kind::Composite);
        font.to_unicode = Self::to_unicode(doc, dict);
        let encoding = doc.lookup(dict, "Encoding");
        let cmap = match encoding.as_deref() {
            Some(Object::Name(n)) => {
                let n = n.as_str();
                font.codes_are_text = n.contains("UCS2") || n.contains("UTF16");
                CMap::identity(n.ends_with("-V"))
            }
            Some(Object::Stream(s)) => {
                let mut cmap = CMap::parse(&doc.decode(s).bytes);
                if !cmap.has_spaces() {
                    cmap = CMap::identity(cmap.vertical);
                }
                cmap
            }
            _ => CMap::identity(false),
        };
        font.vertical = cmap.vertical;
        font.cmap = Some(cmap);

        let descendant = doc
            .lookup(dict, "DescendantFonts")
            .and_then(|d| d.as_array().and_then(|a| a.first()).cloned());
        let descendant = descendant.as_ref().map(|d| doc.resolve(d));
        let Some(cid) = descendant.as_deref().and_then(Object::as_dict) else {
            return font;
        };
        let default = cid.num("DW").map_or(1.0, |w| w as f32 / 1000.0);
        let mut ranges = Vec::new();
        if let Some(w) = doc.lookup(cid, "W")
            && let Some(w) = w.as_array()
        {
            let mut i = 0;
            while i + 1 < w.len() {
                let Some(first) = doc.num(&w[i]).map(|v| v as u32) else {
                    break;
                };
                match &*doc.resolve(&w[i + 1]) {
                    Object::Array(list) => {
                        for (j, o) in list.iter().enumerate() {
                            let width = doc.num(o).unwrap_or(0.0) as f32 / 1000.0;
                            ranges.push((first + j as u32, first + j as u32, width));
                        }
                        i += 2;
                    }
                    o => {
                        let (Some(last), Some(width)) =
                            (o.as_f64(), w.get(i + 2).and_then(|o| doc.num(o)))
                        else {
                            break;
                        };
                        ranges.push((first, last as u32, width as f32 / 1000.0));
                        i += 3;
                    }
                }
            }
        }
        ranges.sort_by_key(|r| r.0);
        font.widths = Widths::Composite { default, ranges };

        let descriptor = doc.lookup(cid, "FontDescriptor");
        let desc = descriptor.as_deref().and_then(Object::as_dict);
        let file = |key: &str| -> Option<(Vec<u8>, Option<String>)> {
            let v = doc.lookup(desc?, key)?;
            let s = v.as_stream()?;
            Some((
                doc.decode(s).bytes,
                s.dict.name("Subtype").map(str::to_string),
            ))
        };
        if let Some((bytes, _)) = file("FontFile2") {
            let map = match doc.lookup(cid, "CIDToGIDMap").as_deref() {
                Some(Object::Stream(s)) => GlyphMap::Table(
                    doc.decode(s)
                        .bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&c| u16::from_be_bytes(c))
                        .collect(),
                ),
                _ => GlyphMap::Identity,
            };
            font.program = Program::Sfnt {
                data: bytes.into(),
                index: 0,
                map,
            };
        } else if let Some((bytes, sub)) = file("FontFile3") {
            let data: Arc<[u8]> = bytes.into();
            if sub.as_deref() == Some("OpenType") || data.starts_with(b"OTTO") {
                let map = ttf_parser::Face::parse(&data, 0)
                    .ok()
                    .and_then(|f| f.tables().cff)
                    .map_or(GlyphMap::Identity, |t| cid_map(&t));
                font.program = Program::Sfnt {
                    data,
                    index: 0,
                    map,
                };
            } else if let Some(table) = ttf_parser::cff::Table::parse(&data) {
                let map = cid_map(&table);
                font.program = Program::Cff { data, map };
            }
        }
        if matches!(font.program, Program::None) {
            let ordering = doc
                .lookup(cid, "CIDSystemInfo")
                .and_then(|i| {
                    i.as_dict()
                        .and_then(|d| d.get("Ordering"))
                        .and_then(Object::as_str)
                        .map(<[u8]>::to_vec)
                })
                .unwrap_or_default();
            let cjk = matches!(
                ordering.as_slice(),
                b"GB1" | b"CNS1" | b"Japan1" | b"Korea1"
            );
            let name = strip_subset(dict.name("BaseFont").unwrap_or_default()).to_string();
            let flags = desc.and_then(|d| d.int("Flags")).unwrap_or(0);
            let (family, bold, italic) = if cjk {
                (Family::Cjk, false, false)
            } else {
                family_of(
                    &name,
                    flags,
                    desc.and_then(|d| d.num("FontWeight")),
                    desc.and_then(|d| d.num("ItalicAngle")).unwrap_or(0.0),
                )
            };
            if let Some(face) = subs.face(family, bold, italic) {
                // By text: the codes' text, through the face's own cmap.
                font.program = Program::Sfnt {
                    data: Arc::clone(&face.data),
                    index: face.index,
                    map: GlyphMap::ByText,
                };
            }
        }
        font.metrics(desc);
        font
    }

    /// The codes of `bytes`, each with its length.
    pub fn codes<'a>(&'a self, bytes: &'a [u8]) -> impl Iterator<Item = (u32, usize)> + 'a {
        let mut at = 0;
        std::iter::from_fn(move || {
            if at >= bytes.len() {
                return None;
            }
            let (code, len) = match &self.cmap {
                Some(cmap) => cmap.next_code(&bytes[at..]),
                None => (u32::from(bytes[at]), 1),
            };
            let len = len.max(1);
            at += len;
            Some((code, len))
        })
    }

    /// The CID a composite font's code names; a simple font's code itself.
    fn cid(&self, code: u32, len: usize) -> u32 {
        match &self.cmap {
            Some(cmap) => cmap.cid(code, len).unwrap_or(0),
            None => code,
        }
    }

    /// How far code `code` advances, in text space at a font size of one.
    pub fn width(&self, code: u32, len: usize) -> f32 {
        match &self.widths {
            Widths::Simple(w) => w.get(code as usize).copied().unwrap_or(0.0),
            Widths::Composite { default, ranges } => {
                let cid = self.cid(code, len);
                let i = ranges.partition_point(|r| r.0 <= cid);
                ranges[..i]
                    .iter()
                    .rev()
                    .find(|r| (r.0..=r.1).contains(&cid))
                    .map_or(*default, |r| r.2)
            }
        }
    }

    /// The text code `code` shows, empty where it is unknown.
    pub fn text(&self, code: u32, len: usize) -> String {
        if let Some(t) = self.to_unicode.as_ref().and_then(|t| t.text(code, len)) {
            return t;
        }
        match self.kind {
            Kind::Simple | Kind::Type3 => self.code_text(code as u8).unwrap_or_default(),
            Kind::Composite => {
                if self.codes_are_text {
                    return char::from_u32(code).map(String::from).unwrap_or_default();
                }
                self.reverse_text(self.cid(code, len))
                    .map(String::from)
                    .unwrap_or_default()
            }
        }
    }

    /// A composite font's glyph's text from its program's cmap.
    fn reverse_text(&self, cid: u32) -> Option<char> {
        let Program::Sfnt { data, index, map } = &self.program else {
            return None;
        };
        let g = map.glyph(cid)?;
        let mut reverse = self.reverse.lock().unwrap();
        let table = reverse.get_or_insert_with(|| {
            let mut t = HashMap::new();
            if let Ok(face) = ttf_parser::Face::parse(data, *index)
                && let Some(cmap) = face.tables().cmap
            {
                for sub in cmap.subtables {
                    if sub.is_unicode() {
                        sub.codepoints(|cp| {
                            if let (Some(g), Some(c)) = (sub.glyph_index(cp), char::from_u32(cp)) {
                                t.entry(g.0).or_insert(c);
                            }
                        });
                    }
                }
            }
            t
        });
        table.get(&g).copied()
    }

    /// Whether code `code` is the single-byte space word spacing widens.
    pub fn is_space(&self, code: u32, len: usize) -> bool {
        code == 32 && len == 1
    }

    /// The glyph name a Type 3 font's code names.
    pub fn glyph_name(&self, code: u32) -> Option<&str> {
        self.names.as_ref()?.get(code as usize)?.as_deref()
    }

    /// Code `code`'s outline in text space at a font size of one, `y` up.
    pub fn outline(&self, code: u32, len: usize) -> Option<Arc<[PathCmd]>> {
        if let Some(o) = self.outlines.lock().unwrap().get(&code) {
            return o.clone();
        }
        let outline = self
            .make_outline(code, len)
            .filter(|p| !p.is_empty())
            .map(Arc::from);
        self.outlines.lock().unwrap().insert(code, outline.clone());
        outline
    }

    fn make_outline(&self, code: u32, len: usize) -> Option<Vec<PathCmd>> {
        match &self.program {
            Program::None => None,
            Program::Type1 { font, names } => {
                let name = names.get(code as usize)?.as_deref()?;
                let (path, _) = font.outline(name)?;
                let m = font.matrix;
                let mut c = Collect {
                    m,
                    path: Vec::new(),
                };
                for cmd in path {
                    map_cmd(&mut c, cmd);
                }
                Some(c.path)
            }
            Program::Cff { data, map } => {
                let table = ttf_parser::cff::Table::parse(data)?;
                let g = match self.kind {
                    Kind::Composite => map.glyph(self.cid(code, len))?,
                    _ => map.glyph(code)?,
                };
                let m = table.matrix();
                let mut c = Collect {
                    m: [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty],
                    path: Vec::new(),
                };
                table.outline(ttf_parser::GlyphId(g), &mut c).ok()?;
                Some(c.path)
            }
            Program::Sfnt { data, index, map } => {
                let face = ttf_parser::Face::parse(data, *index).ok()?;
                let g = match (self.kind, map) {
                    // A face standing in for a composite font: by the text.
                    (Kind::Composite, GlyphMap::ByText) => {
                        let text = self.text(code, len);
                        face.glyph_index(text.chars().next()?)?.0
                    }
                    (Kind::Composite, _) => map.glyph(self.cid(code, len))?,
                    _ => map.glyph(code)?,
                };
                let s = 1.0 / f32::from(face.units_per_em().max(1));
                let mut c = Collect {
                    m: [s, 0.0, 0.0, s, 0.0, 0.0],
                    path: Vec::new(),
                };
                face.outline_glyph(ttf_parser::GlyphId(g), &mut c)?;
                Some(c.path)
            }
        }
    }
}

fn map_cmd(c: &mut Collect, cmd: PathCmd) {
    use ttf_parser::OutlineBuilder;
    match cmd {
        PathCmd::MoveTo(p) => c.move_to(p.x, p.y),
        PathCmd::LineTo(p) => c.line_to(p.x, p.y),
        PathCmd::QuadTo(a, p) => c.quad_to(a.x, a.y, p.x, p.y),
        PathCmd::CubicTo(a, b, p) => c.curve_to(a.x, a.y, b.x, b.y, p.x, p.y),
        PathCmd::Close => c.close(),
    }
}

/// A CFF program's CIDs to glyphs: its charset where it is CID-keyed, else
/// each CID its own glyph.
fn cid_map(table: &ttf_parser::cff::Table<'_>) -> GlyphMap {
    let mut m = HashMap::new();
    for g in 0..table.number_of_glyphs() {
        match table.glyph_cid(ttf_parser::GlyphId(g)) {
            Some(cid) => {
                m.insert(u32::from(cid), g);
            }
            None => return GlyphMap::Identity,
        }
    }
    GlyphMap::Cids(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_choose_a_stand_in() {
        assert_eq!(
            family_of("Helvetica-Bold", 0, None, 0.0),
            (Family::Sans, true, false)
        );
        assert_eq!(
            family_of("Times-Italic", 0, None, 0.0),
            (Family::Serif, false, true)
        );
        assert_eq!(
            family_of("CourierNewPSMT", 0, None, 0.0),
            (Family::Mono, false, false)
        );
        assert_eq!(
            family_of("ArialMT", 32, None, 0.0),
            (Family::Sans, false, false)
        );
        assert_eq!(strip_subset("ABCDEF+Garamond"), "Garamond");
        assert_eq!(strip_subset("Not+Tag"), "Not+Tag");
    }
}
