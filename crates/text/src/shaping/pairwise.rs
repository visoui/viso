//! Pairwise shaping: a left-to-right run of printable ASCII shaped from
//! memoized glyph pairs instead of a full shaping pass, where the face makes
//! that exact.
//!
//! It is exact when, under the default features, no substitution covers any
//! of the run's glyphs and every positioning lookup that covers one is a pair
//! adjustment leaving the second glyph's value empty (`valueFormat2` zero).
//! Then a glyph is placed by its own lookups against the glyph after it and
//! nothing else, the next pair starts at that second glyph, and only the
//! second glyph of a pair a lookup acted on is unsafe to break before. So
//! each glyph's position is the first glyph's in its pair shaped alone, the
//! last glyph's is its own shaped alone, and its break flag is the second
//! glyph's in the pair before it. Pairs and singles are shaped once each, by
//! the same plan a full pass would take (Latin when the run holds a letter,
//! otherwise none), and checked as they are: a pair whose glyphs are not the
//! nominal ones, or whose second glyph moved, makes its runs take the full
//! pass.

use rustybuzz::ttf_parser::{self, GlyphId as TtfGlyph, Tag};

use super::{ParsedFace, ShapedGlyph};
use crate::text_position::{GlyphId, RunOffset};

/// The first and last characters shaped pairwise: printable ASCII.
const FIRST: u8 = 0x20;
const LAST: u8 = 0x7e;
const SPAN: usize = (LAST - FIRST + 1) as usize;

/// The features the default plan applies to a left-to-right horizontal run.
/// `frac`, `numr` and `dnom` are left out: they act only around a fraction
/// slash, which printable ASCII lacks.
const DEFAULT_FEATURES: [&[u8; 4]; 23] = [
    b"rvrn", b"ltra", b"ltrm", b"rand", b"trak", b"Harf", b"HARF", b"Buzz", b"BUZZ", b"abvm",
    b"blwm", b"ccmp", b"locl", b"mark", b"mkmk", b"rlig", b"calt", b"clig", b"curs", b"dist",
    b"kern", b"liga", b"rclt",
];

/// Tables the default plan shapes with in place of GSUB and GPOS, or on top.
const BLOCKING_TABLES: [&[u8; 4]; 4] = [b"morx", b"mort", b"kerx", b"trak"];

/// One shaped glyph, in font units.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Placed {
    glyph: u16,
    unsafe_to_break: bool,
    x_advance: i32,
    x_offset: i32,
    y_offset: i32,
}

/// A memoized single or pair.
#[derive(Debug, Clone, Copy, Default)]
enum Memo {
    #[default]
    Unknown,
    /// It does not shape pairwise.
    Unusable,
    /// The (first) glyph as placed, and whether the pair's second glyph is
    /// unsafe to break before.
    Known(Placed, bool),
}

/// The memos of one plan.
#[derive(Debug)]
struct Table {
    singles: [Memo; SPAN],
    /// Rows by first character, made as they are first needed.
    pairs: Vec<Option<Box<[Memo; SPAN]>>>,
}

impl Table {
    fn new() -> Self {
        Self {
            singles: [Memo::Unknown; SPAN],
            pairs: vec![None; SPAN],
        }
    }
}

/// What a face shapes pairwise, and the memos it has made.
#[derive(Debug)]
pub(super) struct Pairwise {
    /// Bit `c - FIRST` is set for each character that may shape pairwise.
    eligible: u128,
    /// Each character's nominal glyph.
    nominal: [u16; SPAN],
    /// The memos of the plan with no script and of the Latin one.
    tables: [Table; 2],
}

impl Pairwise {
    /// Which of `face`'s printable ASCII glyphs shape pairwise.
    pub(super) fn analyze(face: &rustybuzz::Face<'_>) -> Self {
        let mut nominal = [0u16; SPAN];
        for (at, glyph) in nominal.iter_mut().enumerate() {
            let c = char::from(FIRST + at as u8);
            *glyph = face.glyph_index(c).map_or(0, |g| g.0);
        }
        let mut this = Self {
            eligible: 0,
            nominal,
            tables: [Table::new(), Table::new()],
        };
        if !face_shapes_pairwise(face) {
            return this;
        }
        let mut blocked = 0u128;
        for (at, &glyph) in nominal.iter().enumerate() {
            if glyph == 0 || !plain_glyph(face, glyph) {
                blocked |= 1 << at;
            }
        }
        let tables = face.tables();
        if let Some(gsub) = tables.gsub {
            for index in default_lookups(&gsub) {
                let Some(lookup) = gsub.lookups.get(index) else {
                    continue;
                };
                for subtable in lookup
                    .subtables
                    .into_iter::<ttf_parser::gsub::SubstitutionSubtable>()
                {
                    blocked |= match subtable {
                        ttf_parser::gsub::SubstitutionSubtable::Ligature(ligatures) => {
                            ligatures_of_ascii(&nominal, &ligatures)
                        }
                        subtable => covered(&nominal, subtable.coverage()),
                    };
                }
            }
        }
        if let Some(gpos) = tables.gpos {
            let raw = face.raw_face().table(Tag::from_bytes(b"GPOS"));
            for index in default_lookups(&gpos) {
                let Some(lookup) = gpos.lookups.get(index) else {
                    continue;
                };
                let subtables = lookup
                    .subtables
                    .into_iter::<ttf_parser::gpos::PositioningSubtable>();
                for (at, subtable) in subtables.enumerate() {
                    let pairwise =
                        matches!(subtable, ttf_parser::gpos::PositioningSubtable::Pair(_))
                            && !lookup.flags.ignore_base_glyphs()
                            && raw.and_then(|raw| second_value_format(raw, index, at as u16))
                                == Some(0);
                    if !pairwise {
                        blocked |= covered(&nominal, subtable.coverage());
                    }
                }
            }
        }
        this.eligible = !blocked & ((1u128 << SPAN) - 1);
        this
    }

    /// Whether `text` shapes pairwise in `face`.
    pub(super) fn eligible(face: &mut ParsedFace, text: &str) -> bool {
        let pairwise = face
            .pairwise
            .get_or_insert_with(|| Box::new(Pairwise::analyze(&face.face)));
        let bytes = text.as_bytes();
        !bytes.is_empty()
            && bytes
                .iter()
                .all(|&c| (FIRST..=LAST).contains(&c) && pairwise.eligible >> (c - FIRST) & 1 != 0)
    }

    /// Shape `text` pairwise into `out`, in em units of `units_per_em`;
    /// `false`, with `out` left empty, when it does not shape pairwise.
    pub(super) fn shape(
        face: &mut ParsedFace,
        buffer: &mut rustybuzz::UnicodeBuffer,
        text: &str,
        units_per_em: f32,
        out: &mut Vec<ShapedGlyph>,
    ) -> bool {
        let bytes = text.as_bytes();
        let pairwise = face
            .pairwise
            .get_or_insert_with(|| Box::new(Pairwise::analyze(&face.face)));
        if bytes.is_empty()
            || !bytes
                .iter()
                .all(|&c| (FIRST..=LAST).contains(&c) && pairwise.eligible >> (c - FIRST) & 1 != 0)
        {
            return false;
        }
        let latin = bytes.iter().any(u8::is_ascii_alphabetic);
        let em = |units: i32| units as f32 / units_per_em;
        out.reserve(bytes.len());
        let mut unsafe_next = false;
        for (at, &c) in bytes.iter().enumerate() {
            let memo = match bytes.get(at + 1) {
                Some(&next) => pair(face, buffer, latin, c, next),
                None => single(face, buffer, latin, c),
            };
            let Memo::Known(placed, second_unsafe) = memo else {
                out.clear();
                return false;
            };
            out.push(ShapedGlyph {
                glyph_id: GlyphId(placed.glyph),
                cluster: RunOffset(at as u32),
                x_advance: em(placed.x_advance),
                x_offset: em(placed.x_offset),
                y_offset: em(placed.y_offset),
                unsafe_to_break: placed.unsafe_to_break || unsafe_next,
            });
            unsafe_next = second_unsafe;
        }
        true
    }
}

/// Whether `face` shapes with GSUB and GPOS alone, or with a `kern` table
/// that only kerns pairs.
fn face_shapes_pairwise(face: &rustybuzz::Face<'_>) -> bool {
    let raw = face.raw_face();
    if BLOCKING_TABLES
        .iter()
        .any(|tag| raw.table(Tag::from_bytes(tag)).is_some())
    {
        return false;
    }
    face.tables().kern.is_none_or(|kern| {
        kern.subtables.into_iter().all(|subtable| {
            subtable.horizontal
                && !subtable.variable
                && !subtable.has_cross_stream
                && !subtable.has_state_machine
        })
    })
}

/// Whether `glyph` is a base glyph (or unclassified) with no ligature carets.
fn plain_glyph(face: &rustybuzz::Face<'_>, glyph: u16) -> bool {
    let class = face
        .tables()
        .gdef
        .and_then(|gdef| gdef.glyph_class(TtfGlyph(glyph)));
    let carets = face
        .raw_face()
        .table(Tag::from_bytes(b"GDEF"))
        .and_then(|gdef| crate::ligature_caret::ligature_carets(gdef, glyph));
    matches!(class, None | Some(ttf_parser::gdef::GlyphClass::Base)) && carets.is_none()
}

/// The lookups `table`'s default features name; every lookup when the table
/// varies its features, which may swap in others.
fn default_lookups(table: &ttf_parser::opentype_layout::LayoutTable<'_>) -> Vec<u16> {
    if table.variations.is_some() {
        return (0..table.lookups.len()).collect();
    }
    let mut lookups: Vec<u16> = table
        .features
        .into_iter()
        .filter(|feature| DEFAULT_FEATURES.contains(&&feature.tag.to_bytes()))
        .flat_map(|feature| feature.lookup_indices)
        .collect();
    lookups.sort_unstable();
    lookups.dedup();
    lookups
}

/// The characters whose nominal glyphs `coverage` holds.
fn covered(nominal: &[u16; SPAN], coverage: ttf_parser::opentype_layout::Coverage<'_>) -> u128 {
    nominal
        .iter()
        .enumerate()
        .filter(|&(_, &glyph)| coverage.contains(TtfGlyph(glyph)))
        .fold(0, |bits, (at, _)| bits | 1 << at)
}

/// The characters that start a ligature of `ligatures` made of printable
/// ASCII alone: a ligature needing any other glyph never forms in such a run.
fn ligatures_of_ascii(
    nominal: &[u16; SPAN],
    ligatures: &ttf_parser::gsub::LigatureSubstitution<'_>,
) -> u128 {
    let ascii = |glyph: TtfGlyph| nominal.contains(&glyph.0);
    nominal
        .iter()
        .enumerate()
        .filter(|&(_, &glyph)| {
            let Some(at) = ligatures.coverage.get(TtfGlyph(glyph)) else {
                return false;
            };
            // A set that does not parse is taken to form.
            ligatures.ligature_sets.get(at).is_none_or(|set| {
                set.into_iter()
                    .any(|ligature| ligature.components.into_iter().all(ascii))
            })
        })
        .fold(0, |bits, (at, _)| bits | 1 << at)
}

/// The `valueFormat2` of subtable `subtable` of GPOS lookup `lookup`, when it
/// is a pair adjustment (through an extension or not).
fn second_value_format(gpos: &[u8], lookup: u16, subtable: u16) -> Option<u16> {
    let u16_at = |at: usize| Some(u16::from_be_bytes(gpos.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_be_bytes(gpos.get(at..at + 4)?.try_into().ok()?));
    let list = usize::from(u16_at(8)?);
    let start = list + usize::from(u16_at(list + 2 + 2 * usize::from(lookup))?);
    let mut kind = u16_at(start)?;
    if subtable >= u16_at(start + 4)? {
        return None;
    }
    let mut at = start + usize::from(u16_at(start + 6 + 2 * usize::from(subtable))?);
    if kind == 9 {
        kind = u16_at(at + 2)?;
        at += usize::try_from(u32_at(at + 4)?).ok()?;
    }
    (kind == 2).then_some(())?;
    u16_at(at + 6)
}

/// Shape `text` (one or two characters) whole with the plan for its script
/// (Latin, or none): each glyph as placed, when there is one per character,
/// in order.
fn shape_small(
    face: &mut ParsedFace,
    buffer: &mut rustybuzz::UnicodeBuffer,
    latin: bool,
    text: &str,
) -> Option<[Placed; 2]> {
    let mut input = std::mem::take(buffer);
    input.set_direction(rustybuzz::Direction::LeftToRight);
    input.push_str(text);
    if latin {
        input.set_script(rustybuzz::script::LATIN);
    }
    input.guess_segment_properties();
    let plan = face.plan(&input);
    let shaped = rustybuzz::shape_with_plan(&face.face, &face.plans[plan].plan, input);
    let mut placed = [Placed::default(); 2];
    let infos = shaped.glyph_infos();
    let fits = infos.len() == text.len()
        && infos
            .iter()
            .enumerate()
            .all(|(at, info)| info.cluster == at as u32);
    if fits {
        for ((slot, info), position) in placed.iter_mut().zip(infos).zip(shaped.glyph_positions()) {
            *slot = Placed {
                glyph: info.glyph_id as u16,
                unsafe_to_break: info.unsafe_to_break(),
                x_advance: position.x_advance,
                x_offset: position.x_offset,
                y_offset: position.y_offset,
            };
        }
    }
    *buffer = shaped.clear();
    fits.then_some(placed)
}

/// The memo of `c` alone, made if it is not yet.
fn single(
    face: &mut ParsedFace,
    buffer: &mut rustybuzz::UnicodeBuffer,
    latin: bool,
    c: u8,
) -> Memo {
    let at = usize::from(c - FIRST);
    let pairwise = face.pairwise.as_ref().expect("analyzed");
    if let memo @ (Memo::Known(..) | Memo::Unusable) =
        pairwise.tables[usize::from(latin)].singles[at]
    {
        return memo;
    }
    let nominal = pairwise.nominal[at];
    let memo = match shape_small(face, buffer, latin, char::from(c).encode_utf8(&mut [0; 4])) {
        Some([placed, _]) if placed.glyph == nominal => Memo::Known(placed, false),
        _ => Memo::Unusable,
    };
    face.pairwise.as_mut().expect("analyzed").tables[usize::from(latin)].singles[at] = memo;
    memo
}

/// The memo of `a` before `b`, made if it is not yet.
fn pair(
    face: &mut ParsedFace,
    buffer: &mut rustybuzz::UnicodeBuffer,
    latin: bool,
    a: u8,
    b: u8,
) -> Memo {
    let (row, column) = (usize::from(a - FIRST), usize::from(b - FIRST));
    let table = usize::from(latin);
    let pairwise = face.pairwise.as_ref().expect("analyzed");
    if let Some(memos) = &pairwise.tables[table].pairs[row]
        && let memo @ (Memo::Known(..) | Memo::Unusable) = memos[column]
    {
        return memo;
    }
    let (first, second) = (pairwise.nominal[row], pairwise.nominal[column]);
    // The second glyph must sit as it does alone: the pair moved only the first.
    let alone = match single(face, buffer, latin, b) {
        Memo::Known(placed, _) => Some(placed),
        _ => None,
    };
    let text = [a, b];
    let text = std::str::from_utf8(&text).expect("ascii");
    let memo = match (shape_small(face, buffer, latin, text), alone) {
        (Some([one, two]), Some(alone))
            if one.glyph == first
                && two.glyph == second
                && (two.x_advance, two.x_offset, two.y_offset)
                    == (alone.x_advance, alone.x_offset, alone.y_offset) =>
        {
            Memo::Known(one, two.unsafe_to_break)
        }
        _ => Memo::Unusable,
    };
    let memos = face.pairwise.as_mut().expect("analyzed").tables[table].pairs[row]
        .get_or_insert_with(|| Box::new([Memo::Unknown; SPAN]));
    memos[column] = memo;
    memo
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::FontFaceId;
    use crate::shaping::{Direction, Shaper};
    use crate::variation::Variations;

    /// Faces with GSUB and GPOS kerning, a variable one among them; more by
    /// path in `VISO_SHAPING_FONTS` (colon-separated).
    fn faces() -> Vec<(String, Vec<u8>)> {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
        let mut paths: Vec<String> = [
            "crates/text/tests/fixtures/DejaVuSans-subset.ttf",
            "crates/text/tests/fixtures/RobotoVF-subset.ttf",
            "examples/gallery/assets/fonts/NotoSans-Regular.ttf",
            "examples/gallery/assets/fonts/NotoSans-Italic.ttf",
            "examples/gallery/assets/fonts/LiberationMono-Regular.ttf",
        ]
        .iter()
        .map(|path| format!("{root}/{path}"))
        .collect();
        if let Ok(more) = std::env::var("VISO_SHAPING_FONTS") {
            paths.extend(more.split(':').filter(|p| !p.is_empty()).map(String::from));
        }
        paths
            .into_iter()
            .map(|path| {
                let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
                (path, bytes)
            })
            .collect()
    }

    /// `text` shaped by a full pass, as the shaper reports it.
    fn full(face: &rustybuzz::Face<'_>, text: &str) -> Vec<ShapedGlyph> {
        let mut buffer = rustybuzz::UnicodeBuffer::new();
        buffer.set_direction(rustybuzz::Direction::LeftToRight);
        buffer.push_str(text);
        buffer.guess_segment_properties();
        let shaped = rustybuzz::shape(face, &[], buffer);
        let em = face.units_per_em() as f32;
        shaped
            .glyph_infos()
            .iter()
            .zip(shaped.glyph_positions())
            .map(|(info, pos)| ShapedGlyph {
                glyph_id: GlyphId(info.glyph_id as u16),
                cluster: RunOffset(info.cluster),
                x_advance: pos.x_advance as f32 / em,
                x_offset: pos.x_offset as f32 / em,
                y_offset: pos.y_offset as f32 / em,
                unsafe_to_break: info.unsafe_to_break(),
            })
            .collect()
    }

    /// Every pair of printable ASCII, and some thousands of longer runs, shape
    /// pairwise exactly as a full pass does.
    #[test]
    fn pairwise_runs_match_a_full_pass() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut texts: Vec<String> = (FIRST..=LAST)
            .flat_map(|a| (FIRST..=LAST).map(move |b| String::from_utf8(vec![a, b]).unwrap()))
            .collect();
        for _ in 0..4000 {
            let len = 1 + next() as usize % 12;
            let pool: &[u8] = if next() % 2 == 0 {
                b"0123456789.,:-+ "
            } else {
                b" !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~"
            };
            let text: Vec<u8> = (0..len)
                .map(|_| pool[next() as usize % pool.len()])
                .collect();
            texts.push(String::from_utf8(text).unwrap());
        }
        texts.extend(
            [
                "office",
                "AVATAR",
                "To.",
                "fi fl ffi",
                "123456",
                "W.A.",
                "Ta",
                "\"quoted\"",
                "1/2",
            ]
            .map(String::from),
        );
        for (path, bytes) in faces() {
            let face = rustybuzz::Face::from_slice(&bytes, 0).expect("a face");
            let eligible = Pairwise::analyze(&face).eligible.count_ones();
            let sfnt: Arc<[u8]> = bytes.clone().into();
            let mut shaper = Shaper::new();
            for text in &texts {
                let run = shaper
                    .shape_run(
                        FontFaceId(1),
                        &sfnt,
                        0,
                        &Variations::default(),
                        text,
                        Direction::LeftToRight,
                    )
                    .expect("shapes");
                assert_eq!(run.glyphs, full(&face, text), "{path}: {text:?}");
            }
            eprintln!("{path}: {eligible} of {SPAN} characters shape pairwise");
        }
    }

    #[test]
    fn a_face_that_kerns_shapes_most_ascii_pairwise() {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/gallery/assets/fonts/NotoSans-Regular.ttf"
        ))
        .unwrap();
        let face = rustybuzz::Face::from_slice(&bytes, 0).unwrap();
        let pairwise = Pairwise::analyze(&face);
        for c in b"0123456789 .," {
            assert!(
                pairwise.eligible >> (c - FIRST) & 1 != 0,
                "{:?}",
                char::from(*c)
            );
        }
    }
}
