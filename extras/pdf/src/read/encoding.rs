//! The simple fonts' encodings — Standard, WinAnsi, MacRoman — as the text
//! each code shows, and the glyph names they and the fonts use, mapped to
//! that text both ways.

/// A base encoding a simple font names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base {
    Standard,
    WinAnsi,
    MacRoman,
}

impl Base {
    pub fn named(name: &str) -> Option<Base> {
        match name {
            "StandardEncoding" => Some(Base::Standard),
            "WinAnsiEncoding" => Some(Base::WinAnsi),
            "MacRomanEncoding" => Some(Base::MacRoman),
            _ => None,
        }
    }

    /// The character code `code` shows, `None` where it shows none.
    pub fn char(self, code: u8) -> Option<char> {
        let u = match self {
            Base::Standard => standard(code),
            Base::WinAnsi => win_ansi(code),
            Base::MacRoman => mac_roman(code),
        };
        (u != 0).then(|| char::from_u32(u32::from(u))).flatten()
    }

    /// The glyph name code `code` names.
    pub fn name(self, code: u8) -> Option<&'static str> {
        name_of(self.char(code)?)
    }
}

fn standard(code: u8) -> u16 {
    match code {
        0x27 => 0x2019,
        0x60 => 0x2018,
        0x20..=0x7e => u16::from(code),
        0xa1 => 0xa1,
        0xa2 => 0xa2,
        0xa3 => 0xa3,
        0xa4 => 0x2044,
        0xa5 => 0xa5,
        0xa6 => 0x0192,
        0xa7 => 0xa7,
        0xa8 => 0xa4,
        0xa9 => 0x27,
        0xaa => 0x201c,
        0xab => 0xab,
        0xac => 0x2039,
        0xad => 0x203a,
        0xae => 0xfb01,
        0xaf => 0xfb02,
        0xb1 => 0x2013,
        0xb2 => 0x2020,
        0xb3 => 0x2021,
        0xb4 => 0xb7,
        0xb6 => 0xb6,
        0xb7 => 0x2022,
        0xb8 => 0x201a,
        0xb9 => 0x201e,
        0xba => 0x201d,
        0xbb => 0xbb,
        0xbc => 0x2026,
        0xbd => 0x2030,
        0xbf => 0xbf,
        0xc1 => 0x60,
        0xc2 => 0xb4,
        0xc3 => 0x02c6,
        0xc4 => 0x02dc,
        0xc5 => 0xaf,
        0xc6 => 0x02d8,
        0xc7 => 0x02d9,
        0xc8 => 0xa8,
        0xca => 0x02da,
        0xcb => 0xb8,
        0xcd => 0x02dd,
        0xce => 0x02db,
        0xcf => 0x02c7,
        0xd0 => 0x2014,
        0xe1 => 0xc6,
        0xe3 => 0xaa,
        0xe8 => 0x0141,
        0xe9 => 0xd8,
        0xea => 0x0152,
        0xeb => 0xba,
        0xf1 => 0xe6,
        0xf5 => 0x0131,
        0xf8 => 0x0142,
        0xf9 => 0xf8,
        0xfa => 0x0153,
        0xfb => 0xdf,
        _ => 0,
    }
}

fn win_ansi(code: u8) -> u16 {
    const HIGH: [u16; 32] = [
        0x20ac, 0x2022, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x2022, 0x017d, 0x2022, 0x2022, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022,
        0x2013, 0x2014, 0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0x2022, 0x017e, 0x0178,
    ];
    match code {
        0x20..=0x7e => u16::from(code),
        0x7f => 0x2022,
        0x80..=0x9f => HIGH[usize::from(code - 0x80)],
        0xa0 => 0x20,
        0xa1..=0xff => u16::from(code),
        _ => 0,
    }
}

const MAC_HIGH: [u16; 128] = [
    0x00c4, 0x00c5, 0x00c7, 0x00c9, 0x00d1, 0x00d6, 0x00dc, 0x00e1, 0x00e0, 0x00e2, 0x00e4, 0x00e3,
    0x00e5, 0x00e7, 0x00e9, 0x00e8, 0x00ea, 0x00eb, 0x00ed, 0x00ec, 0x00ee, 0x00ef, 0x00f1, 0x00f3,
    0x00f2, 0x00f4, 0x00f6, 0x00f5, 0x00fa, 0x00f9, 0x00fb, 0x00fc, 0x2020, 0x00b0, 0x00a2, 0x00a3,
    0x00a7, 0x2022, 0x00b6, 0x00df, 0x00ae, 0x00a9, 0x2122, 0x00b4, 0x00a8, 0x2260, 0x00c6, 0x00d8,
    0x221e, 0x00b1, 0x2264, 0x2265, 0x00a5, 0x00b5, 0x2202, 0x2211, 0x220f, 0x03c0, 0x222b, 0x00aa,
    0x00ba, 0x03a9, 0x00e6, 0x00f8, 0x00bf, 0x00a1, 0x00ac, 0x221a, 0x0192, 0x2248, 0x2206, 0x00ab,
    0x00bb, 0x2026, 0x0020, 0x00c0, 0x00c3, 0x00d5, 0x0152, 0x0153, 0x2013, 0x2014, 0x201c, 0x201d,
    0x2018, 0x2019, 0x00f7, 0x25ca, 0x00ff, 0x0178, 0x2044, 0x20ac, 0x2039, 0x203a, 0xfb01, 0xfb02,
    0x2021, 0x00b7, 0x201a, 0x201e, 0x2030, 0x00c2, 0x00ca, 0x00c1, 0x00cb, 0x00c8, 0x00cd, 0x00ce,
    0x00cf, 0x00cc, 0x00d3, 0x00d4, 0xf8ff, 0x00d2, 0x00da, 0x00db, 0x00d9, 0x0131, 0x02c6, 0x02dc,
    0x00af, 0x02d8, 0x02d9, 0x02da, 0x00b8, 0x02dd, 0x02db, 0x02c7,
];

fn mac_roman(code: u8) -> u16 {
    match code {
        0x20..=0x7e => u16::from(code),
        0x80..=0xff => MAC_HIGH[usize::from(code - 0x80)],
        _ => 0,
    }
}

/// The character byte `b` of a PDFDocEncoding text string shows.
pub fn pdf_doc(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x2022, 0x2020, 0x2021, 0x2026, 0x2014, 0x2013, 0x0192, 0x2044, 0x2039, 0x203a, 0x2212,
        0x2030, 0x201e, 0x201c, 0x201d, 0x2018, 0x2019, 0x201a, 0x2122, 0xfb01, 0xfb02, 0x0141,
        0x0152, 0x0160, 0x0178, 0x017d, 0x0131, 0x0142, 0x0153, 0x0161, 0x017e, 0xfffd,
    ];
    const LOW: [u16; 8] = [
        0x02d8, 0x02c7, 0x02c6, 0x02d9, 0x02dd, 0x02db, 0x02da, 0x02dc,
    ];
    let u = match b {
        0x18..=0x1f => LOW[usize::from(b - 0x18)],
        0x80..=0x9f => HIGH[usize::from(b - 0x80)],
        0xa0 => 0x20ac,
        _ => u16::from(b),
    };
    char::from_u32(u32::from(u)).unwrap_or('\u{fffd}')
}

/// The glyph names of the Latin encodings, sorted by name, with the
/// characters they show.
const GLYPHS: &[(&str, u16)] = &[
    ("A", 0x41),
    ("AE", 0xc6),
    ("Aacute", 0xc1),
    ("Abreve", 0x102),
    ("Acircumflex", 0xc2),
    ("Adieresis", 0xc4),
    ("Agrave", 0xc0),
    ("Alpha", 0x391),
    ("Amacron", 0x100),
    ("Aogonek", 0x104),
    ("Aring", 0xc5),
    ("Atilde", 0xc3),
    ("B", 0x42),
    ("Beta", 0x392),
    ("C", 0x43),
    ("Cacute", 0x106),
    ("Ccaron", 0x10c),
    ("Ccedilla", 0xc7),
    ("Chi", 0x3a7),
    ("D", 0x44),
    ("Dcaron", 0x10e),
    ("Dcroat", 0x110),
    ("Delta", 0x2206),
    ("E", 0x45),
    ("Eacute", 0xc9),
    ("Ecaron", 0x11a),
    ("Ecircumflex", 0xca),
    ("Edieresis", 0xcb),
    ("Edotaccent", 0x116),
    ("Egrave", 0xc8),
    ("Emacron", 0x112),
    ("Eogonek", 0x118),
    ("Epsilon", 0x395),
    ("Eta", 0x397),
    ("Eth", 0xd0),
    ("Euro", 0x20ac),
    ("F", 0x46),
    ("G", 0x47),
    ("Gamma", 0x393),
    ("Gbreve", 0x11e),
    ("H", 0x48),
    ("I", 0x49),
    ("Iacute", 0xcd),
    ("Icircumflex", 0xce),
    ("Idieresis", 0xcf),
    ("Idotaccent", 0x130),
    ("Igrave", 0xcc),
    ("Imacron", 0x12a),
    ("Iogonek", 0x12e),
    ("Iota", 0x399),
    ("J", 0x4a),
    ("K", 0x4b),
    ("Kappa", 0x39a),
    ("L", 0x4c),
    ("Lacute", 0x139),
    ("Lambda", 0x39b),
    ("Lcaron", 0x13d),
    ("Lslash", 0x141),
    ("M", 0x4d),
    ("Mu", 0x39c),
    ("N", 0x4e),
    ("Nacute", 0x143),
    ("Ncaron", 0x147),
    ("Ntilde", 0xd1),
    ("Nu", 0x39d),
    ("O", 0x4f),
    ("OE", 0x152),
    ("Oacute", 0xd3),
    ("Ocircumflex", 0xd4),
    ("Odieresis", 0xd6),
    ("Ograve", 0xd2),
    ("Ohungarumlaut", 0x150),
    ("Omacron", 0x14c),
    ("Omega", 0x2126),
    ("Omicron", 0x39f),
    ("Oslash", 0xd8),
    ("Otilde", 0xd5),
    ("P", 0x50),
    ("Phi", 0x3a6),
    ("Pi", 0x3a0),
    ("Psi", 0x3a8),
    ("Q", 0x51),
    ("R", 0x52),
    ("Racute", 0x154),
    ("Rcaron", 0x158),
    ("Rho", 0x3a1),
    ("S", 0x53),
    ("Sacute", 0x15a),
    ("Scaron", 0x160),
    ("Scedilla", 0x15e),
    ("Sigma", 0x3a3),
    ("T", 0x54),
    ("Tau", 0x3a4),
    ("Tcaron", 0x164),
    ("Theta", 0x398),
    ("Thorn", 0xde),
    ("U", 0x55),
    ("Uacute", 0xda),
    ("Ucircumflex", 0xdb),
    ("Udieresis", 0xdc),
    ("Ugrave", 0xd9),
    ("Uhungarumlaut", 0x170),
    ("Umacron", 0x16a),
    ("Uogonek", 0x172),
    ("Upsilon", 0x3a5),
    ("Uring", 0x16e),
    ("V", 0x56),
    ("W", 0x57),
    ("X", 0x58),
    ("Xi", 0x39e),
    ("Y", 0x59),
    ("Yacute", 0xdd),
    ("Ydieresis", 0x178),
    ("Z", 0x5a),
    ("Zacute", 0x179),
    ("Zcaron", 0x17d),
    ("Zdotaccent", 0x17b),
    ("Zeta", 0x396),
    ("a", 0x61),
    ("aacute", 0xe1),
    ("abreve", 0x103),
    ("acircumflex", 0xe2),
    ("acute", 0xb4),
    ("adieresis", 0xe4),
    ("ae", 0xe6),
    ("agrave", 0xe0),
    ("alpha", 0x3b1),
    ("amacron", 0x101),
    ("ampersand", 0x26),
    ("aogonek", 0x105),
    ("apple", 0xf8ff),
    ("approxequal", 0x2248),
    ("aring", 0xe5),
    ("arrowdown", 0x2193),
    ("arrowleft", 0x2190),
    ("arrowright", 0x2192),
    ("arrowup", 0x2191),
    ("asciicircum", 0x5e),
    ("asciitilde", 0x7e),
    ("asterisk", 0x2a),
    ("at", 0x40),
    ("atilde", 0xe3),
    ("b", 0x62),
    ("backslash", 0x5c),
    ("bar", 0x7c),
    ("beta", 0x3b2),
    ("braceleft", 0x7b),
    ("braceright", 0x7d),
    ("bracketleft", 0x5b),
    ("bracketright", 0x5d),
    ("breve", 0x2d8),
    ("brokenbar", 0xa6),
    ("bullet", 0x2022),
    ("c", 0x63),
    ("cacute", 0x107),
    ("caron", 0x2c7),
    ("ccaron", 0x10d),
    ("ccedilla", 0xe7),
    ("cedilla", 0xb8),
    ("cent", 0xa2),
    ("checkmark", 0x2713),
    ("chi", 0x3c7),
    ("circumflex", 0x2c6),
    ("colon", 0x3a),
    ("comma", 0x2c),
    ("copyright", 0xa9),
    ("currency", 0xa4),
    ("d", 0x64),
    ("dagger", 0x2020),
    ("daggerdbl", 0x2021),
    ("dcaron", 0x10f),
    ("dcroat", 0x111),
    ("degree", 0xb0),
    ("delta", 0x3b4),
    ("dieresis", 0xa8),
    ("divide", 0xf7),
    ("dollar", 0x24),
    ("dotaccent", 0x2d9),
    ("dotlessi", 0x131),
    ("dotlessj", 0x237),
    ("e", 0x65),
    ("eacute", 0xe9),
    ("ecaron", 0x11b),
    ("ecircumflex", 0xea),
    ("edieresis", 0xeb),
    ("edotaccent", 0x117),
    ("egrave", 0xe8),
    ("eight", 0x38),
    ("ellipsis", 0x2026),
    ("emacron", 0x113),
    ("emdash", 0x2014),
    ("endash", 0x2013),
    ("eogonek", 0x119),
    ("epsilon", 0x3b5),
    ("equal", 0x3d),
    ("eta", 0x3b7),
    ("eth", 0xf0),
    ("exclam", 0x21),
    ("exclamdown", 0xa1),
    ("f", 0x66),
    ("ff", 0xfb00),
    ("ffi", 0xfb03),
    ("ffl", 0xfb04),
    ("fi", 0xfb01),
    ("five", 0x35),
    ("fl", 0xfb02),
    ("florin", 0x192),
    ("four", 0x34),
    ("fraction", 0x2044),
    ("g", 0x67),
    ("gamma", 0x3b3),
    ("gbreve", 0x11f),
    ("germandbls", 0xdf),
    ("grave", 0x60),
    ("greater", 0x3e),
    ("greaterequal", 0x2265),
    ("guillemotleft", 0xab),
    ("guillemotright", 0xbb),
    ("guilsinglleft", 0x2039),
    ("guilsinglright", 0x203a),
    ("h", 0x68),
    ("hungarumlaut", 0x2dd),
    ("hyphen", 0x2d),
    ("i", 0x69),
    ("iacute", 0xed),
    ("icircumflex", 0xee),
    ("idieresis", 0xef),
    ("igrave", 0xec),
    ("imacron", 0x12b),
    ("infinity", 0x221e),
    ("integral", 0x222b),
    ("iogonek", 0x12f),
    ("iota", 0x3b9),
    ("j", 0x6a),
    ("k", 0x6b),
    ("kappa", 0x3ba),
    ("l", 0x6c),
    ("lacute", 0x13a),
    ("lambda", 0x3bb),
    ("lcaron", 0x13e),
    ("less", 0x3c),
    ("lessequal", 0x2264),
    ("logicalnot", 0xac),
    ("lozenge", 0x25ca),
    ("lslash", 0x142),
    ("m", 0x6d),
    ("macron", 0xaf),
    ("minus", 0x2212),
    ("mu", 0xb5),
    ("multiply", 0xd7),
    ("n", 0x6e),
    ("nacute", 0x144),
    ("nbspace", 0xa0),
    ("ncaron", 0x148),
    ("nine", 0x39),
    ("notequal", 0x2260),
    ("ntilde", 0xf1),
    ("nu", 0x3bd),
    ("numbersign", 0x23),
    ("o", 0x6f),
    ("oacute", 0xf3),
    ("ocircumflex", 0xf4),
    ("odieresis", 0xf6),
    ("oe", 0x153),
    ("ogonek", 0x2db),
    ("ograve", 0xf2),
    ("ohungarumlaut", 0x151),
    ("omacron", 0x14d),
    ("omega", 0x3c9),
    ("omicron", 0x3bf),
    ("one", 0x31),
    ("onehalf", 0xbd),
    ("onequarter", 0xbc),
    ("onesuperior", 0xb9),
    ("ordfeminine", 0xaa),
    ("ordmasculine", 0xba),
    ("oslash", 0xf8),
    ("otilde", 0xf5),
    ("p", 0x70),
    ("paragraph", 0xb6),
    ("parenleft", 0x28),
    ("parenright", 0x29),
    ("partialdiff", 0x2202),
    ("percent", 0x25),
    ("period", 0x2e),
    ("periodcentered", 0xb7),
    ("perthousand", 0x2030),
    ("phi", 0x3c6),
    ("pi", 0x3c0),
    ("plus", 0x2b),
    ("plusminus", 0xb1),
    ("product", 0x220f),
    ("psi", 0x3c8),
    ("q", 0x71),
    ("question", 0x3f),
    ("questiondown", 0xbf),
    ("quotedbl", 0x22),
    ("quotedblbase", 0x201e),
    ("quotedblleft", 0x201c),
    ("quotedblright", 0x201d),
    ("quoteleft", 0x2018),
    ("quoteright", 0x2019),
    ("quotesinglbase", 0x201a),
    ("quotesingle", 0x27),
    ("r", 0x72),
    ("racute", 0x155),
    ("radical", 0x221a),
    ("rcaron", 0x159),
    ("registered", 0xae),
    ("rho", 0x3c1),
    ("ring", 0x2da),
    ("s", 0x73),
    ("sacute", 0x15b),
    ("scaron", 0x161),
    ("scedilla", 0x15f),
    ("section", 0xa7),
    ("semicolon", 0x3b),
    ("seven", 0x37),
    ("sigma", 0x3c3),
    ("six", 0x36),
    ("slash", 0x2f),
    ("space", 0x20),
    ("sterling", 0xa3),
    ("summation", 0x2211),
    ("t", 0x74),
    ("tau", 0x3c4),
    ("tcaron", 0x165),
    ("theta", 0x3b8),
    ("thorn", 0xfe),
    ("three", 0x33),
    ("threequarters", 0xbe),
    ("threesuperior", 0xb3),
    ("tilde", 0x2dc),
    ("trademark", 0x2122),
    ("two", 0x32),
    ("twosuperior", 0xb2),
    ("u", 0x75),
    ("uacute", 0xfa),
    ("ucircumflex", 0xfb),
    ("udieresis", 0xfc),
    ("ugrave", 0xf9),
    ("uhungarumlaut", 0x171),
    ("umacron", 0x16b),
    ("underscore", 0x5f),
    ("uogonek", 0x173),
    ("upsilon", 0x3c5),
    ("uring", 0x16f),
    ("v", 0x76),
    ("w", 0x77),
    ("x", 0x78),
    ("xi", 0x3be),
    ("y", 0x79),
    ("yacute", 0xfd),
    ("ydieresis", 0xff),
    ("yen", 0xa5),
    ("z", 0x7a),
    ("zacute", 0x17a),
    ("zcaron", 0x17e),
    ("zdotaccent", 0x17c),
    ("zero", 0x30),
    ("zeta", 0x3b6),
];

/// The text glyph name `name` shows: a name of the list, `uniXXXX…`,
/// `uXXXX`, a ligature of names joined by `_`, or a name with a suffix
/// after a `.`.
pub fn text_of(name: &str) -> Option<String> {
    let base = name.split('.').next().unwrap_or(name);
    if base.is_empty() {
        return None;
    }
    if base.contains('_') {
        let parts: Option<Vec<String>> = base.split('_').map(text_of).collect();
        return parts.map(|p| p.concat());
    }
    if let Ok(i) = GLYPHS.binary_search_by(|(n, _)| (*n).cmp(base)) {
        return char::from_u32(u32::from(GLYPHS[i].1)).map(String::from);
    }
    if let Some(hex) = base.strip_prefix("uni")
        && hex.len() >= 4
        && hex.len() % 4 == 0
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let units: Vec<u16> = (0..hex.len())
            .step_by(4)
            .map(|i| u16::from_str_radix(&hex[i..i + 4], 16).unwrap_or(0xfffd))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if let Some(hex) = base.strip_prefix('u')
        && (4..=6).contains(&hex.len())
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return u32::from_str_radix(hex, 16)
            .ok()
            .and_then(char::from_u32)
            .map(String::from);
    }
    None
}

/// The glyph name of the list showing `c`.
pub fn name_of(c: char) -> Option<&'static str> {
    static BY_CHAR: std::sync::OnceLock<Vec<(u16, &'static str)>> = std::sync::OnceLock::new();
    let table = BY_CHAR.get_or_init(|| {
        let mut t: Vec<(u16, &'static str)> = GLYPHS.iter().map(|&(n, u)| (u, n)).collect();
        // The names the encodings use first where two show the same.
        t.sort_by_key(|&(u, n)| (u, n == "nbspace" || n == "Omega" || n == "Delta"));
        t.dedup_by_key(|e| e.0);
        t
    });
    let u = u16::try_from(u32::from(c)).ok()?;
    let i = table.binary_search_by_key(&u, |e| e.0).ok()?;
    Some(table[i].1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glyph_list_is_sorted() {
        assert!(
            GLYPHS.windows(2).all(|w| w[0].0 < w[1].0),
            "sorted and unique"
        );
    }

    #[test]
    fn names_map_to_text_and_back() {
        assert_eq!(text_of("Aacute").as_deref(), Some("Á"));
        assert_eq!(text_of("uni4E2D").as_deref(), Some("中"));
        assert_eq!(text_of("u1F600").as_deref(), Some("😀"));
        assert_eq!(text_of("f_i").as_deref(), Some("fi"));
        assert_eq!(text_of("a.sc").as_deref(), Some("a"));
        assert_eq!(name_of('é'), Some("eacute"));
        assert_eq!(name_of(' '), Some("space"));
    }

    #[test]
    fn the_encodings_show_their_characters() {
        assert_eq!(Base::WinAnsi.char(0x93), Some('\u{201c}'));
        assert_eq!(Base::Standard.char(0x27), Some('\u{2019}'));
        assert_eq!(Base::MacRoman.char(0x8e), Some('é'));
        assert_eq!(Base::Standard.name(0xae), Some("fi"));
        assert_eq!(Base::WinAnsi.name(b'A'), Some("A"));
    }
}
