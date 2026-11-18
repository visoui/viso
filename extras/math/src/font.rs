//! An OpenType math font: its MATH constants read once, and the per-glyph
//! data the layout asks of it — advances, ink boxes, italic corrections,
//! accent attachments, cut-in kerns, size variants and assemblies, and the
//! script and dotless alternates of its `ssty` and `dtls` features.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ttf_parser::gsub::{SingleSubstitution, SubstitutionSubtable};
use ttf_parser::{Face, GlyphId, Tag};

/// Why bytes could not be used as a math font.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontError {
    /// The bytes are no OpenType font.
    Unreadable,
    /// The font has no MATH table, or one with no constants.
    NoMathTable,
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            FontError::Unreadable => "not an OpenType font",
            FontError::NoMathTable => "the font has no MATH table",
        })
    }
}

impl std::error::Error for FontError {}

#[derive(Debug, Clone)]
enum Bytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

/// The MATH constants, in font units.
#[derive(Debug, Clone, Copy, Default)]
#[allow(missing_docs)]
pub(crate) struct Constants {
    pub script_scale: f32,
    pub script_script_scale: f32,
    pub display_operator_min_height: f32,
    pub axis_height: f32,
    pub accent_base_height: f32,
    pub subscript_shift_down: f32,
    pub subscript_top_max: f32,
    pub subscript_baseline_drop_min: f32,
    pub superscript_shift_up: f32,
    pub superscript_shift_up_cramped: f32,
    pub superscript_bottom_min: f32,
    pub superscript_baseline_drop_max: f32,
    pub sub_superscript_gap_min: f32,
    pub superscript_bottom_max_with_subscript: f32,
    pub space_after_script: f32,
    pub upper_limit_gap_min: f32,
    pub upper_limit_baseline_rise_min: f32,
    pub lower_limit_gap_min: f32,
    pub lower_limit_baseline_drop_min: f32,
    pub stack_top_shift_up: f32,
    pub stack_top_display_style_shift_up: f32,
    pub stack_bottom_shift_down: f32,
    pub stack_bottom_display_style_shift_down: f32,
    pub stack_gap_min: f32,
    pub stack_display_style_gap_min: f32,
    pub stretch_stack_top_shift_up: f32,
    pub stretch_stack_bottom_shift_down: f32,
    pub stretch_stack_gap_above_min: f32,
    pub stretch_stack_gap_below_min: f32,
    pub fraction_numerator_shift_up: f32,
    pub fraction_numerator_display_style_shift_up: f32,
    pub fraction_denominator_shift_down: f32,
    pub fraction_denominator_display_style_shift_down: f32,
    pub fraction_numerator_gap_min: f32,
    pub fraction_num_display_style_gap_min: f32,
    pub fraction_rule_thickness: f32,
    pub fraction_denominator_gap_min: f32,
    pub fraction_denom_display_style_gap_min: f32,
    pub overbar_vertical_gap: f32,
    pub overbar_rule_thickness: f32,
    pub overbar_extra_ascender: f32,
    pub underbar_vertical_gap: f32,
    pub underbar_rule_thickness: f32,
    pub underbar_extra_descender: f32,
    pub radical_vertical_gap: f32,
    pub radical_display_style_vertical_gap: f32,
    pub radical_rule_thickness: f32,
    pub radical_extra_ascender: f32,
    pub radical_kern_before_degree: f32,
    pub radical_kern_after_degree: f32,
    pub radical_degree_bottom_raise_percent: f32,
    pub min_connector_overlap: f32,
}

/// A glyph's ink box, in font units, y up.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Ink {
    pub x_min: f32,
    pub y_min: f32,
    pub x_max: f32,
    pub y_max: f32,
}

/// Which corner of a glyph a cut-in kern is read at.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Corner {
    TopRight,
    BottomRight,
}

/// One piece of a glyph assembly: its glyph, how far it reaches along the
/// axis and how much of each end may overlap its neighbour, in font units.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Part {
    pub glyph: GlyphId,
    pub start_connector: f32,
    pub end_connector: f32,
    pub full_advance: f32,
    pub extender: bool,
}

/// A math font. Cheap to share: [`MathFont::clone`] shares its bytes.
///
/// ```
/// let font = viso_latex::MathFont::bundled();
/// assert!(font.units_per_em() > 0.0);
/// ```
#[derive(Debug, Clone)]
pub struct MathFont {
    bytes: Bytes,
    index: u32,
    id: u64,
    upem: f32,
    pub(crate) c: Constants,
    /// The x-height, for `ex` lengths.
    pub(crate) x_height: f32,
    /// Its outlines' outer contours run counter-clockwise, y up.
    pub(crate) ccw: bool,
    /// The lookups of its `ssty` and `dtls` features.
    ssty: Arc<[u16]>,
    dtls: Arc<[u16]>,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(feature = "font")]
static BUNDLED: &[u8] = include_bytes!("../fonts/NewCMMath-Regular.otf");

impl MathFont {
    /// New Computer Modern Math, the font built in; parsed the first time
    /// it is asked for.
    #[cfg(feature = "font")]
    pub fn bundled() -> &'static MathFont {
        static FONT: std::sync::OnceLock<MathFont> = std::sync::OnceLock::new();
        FONT.get_or_init(|| MathFont::from_static(BUNDLED).expect("the built-in math font reads"))
    }

    /// The math font in `bytes`, an OpenType font (face 0 of a collection)
    /// with a MATH table.
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Result<MathFont, FontError> {
        MathFont::read(Bytes::Shared(bytes.into()), 0)
    }

    /// The math font in bytes that live as long as the program.
    pub fn from_static(bytes: &'static [u8]) -> Result<MathFont, FontError> {
        MathFont::read(Bytes::Static(bytes), 0)
    }

    fn read(bytes: Bytes, index: u32) -> Result<MathFont, FontError> {
        let data: &[u8] = match &bytes {
            Bytes::Static(b) => b,
            Bytes::Shared(b) => b,
        };
        let face = Face::parse(data, index).map_err(|_| FontError::Unreadable)?;
        let math = face.tables().math.ok_or(FontError::NoMathTable)?;
        let k = math.constants.ok_or(FontError::NoMathTable)?;
        let v = |m: ttf_parser::math::MathValue| f32::from(m.value);
        let c = Constants {
            script_scale: f32::from(k.script_percent_scale_down()) / 100.0,
            script_script_scale: f32::from(k.script_script_percent_scale_down()) / 100.0,
            display_operator_min_height: f32::from(k.display_operator_min_height()),
            axis_height: v(k.axis_height()),
            accent_base_height: v(k.accent_base_height()),
            subscript_shift_down: v(k.subscript_shift_down()),
            subscript_top_max: v(k.subscript_top_max()),
            subscript_baseline_drop_min: v(k.subscript_baseline_drop_min()),
            superscript_shift_up: v(k.superscript_shift_up()),
            superscript_shift_up_cramped: v(k.superscript_shift_up_cramped()),
            superscript_bottom_min: v(k.superscript_bottom_min()),
            superscript_baseline_drop_max: v(k.superscript_baseline_drop_max()),
            sub_superscript_gap_min: v(k.sub_superscript_gap_min()),
            superscript_bottom_max_with_subscript: v(k.superscript_bottom_max_with_subscript()),
            space_after_script: v(k.space_after_script()),
            upper_limit_gap_min: v(k.upper_limit_gap_min()),
            upper_limit_baseline_rise_min: v(k.upper_limit_baseline_rise_min()),
            lower_limit_gap_min: v(k.lower_limit_gap_min()),
            lower_limit_baseline_drop_min: v(k.lower_limit_baseline_drop_min()),
            stack_top_shift_up: v(k.stack_top_shift_up()),
            stack_top_display_style_shift_up: v(k.stack_top_display_style_shift_up()),
            stack_bottom_shift_down: v(k.stack_bottom_shift_down()),
            stack_bottom_display_style_shift_down: v(k.stack_bottom_display_style_shift_down()),
            stack_gap_min: v(k.stack_gap_min()),
            stack_display_style_gap_min: v(k.stack_display_style_gap_min()),
            stretch_stack_top_shift_up: v(k.stretch_stack_top_shift_up()),
            stretch_stack_bottom_shift_down: v(k.stretch_stack_bottom_shift_down()),
            stretch_stack_gap_above_min: v(k.stretch_stack_gap_above_min()),
            stretch_stack_gap_below_min: v(k.stretch_stack_gap_below_min()),
            fraction_numerator_shift_up: v(k.fraction_numerator_shift_up()),
            fraction_numerator_display_style_shift_up: v(
                k.fraction_numerator_display_style_shift_up()
            ),
            fraction_denominator_shift_down: v(k.fraction_denominator_shift_down()),
            fraction_denominator_display_style_shift_down: v(
                k.fraction_denominator_display_style_shift_down()
            ),
            fraction_numerator_gap_min: v(k.fraction_numerator_gap_min()),
            fraction_num_display_style_gap_min: v(k.fraction_num_display_style_gap_min()),
            fraction_rule_thickness: v(k.fraction_rule_thickness()),
            fraction_denominator_gap_min: v(k.fraction_denominator_gap_min()),
            fraction_denom_display_style_gap_min: v(k.fraction_denom_display_style_gap_min()),
            overbar_vertical_gap: v(k.overbar_vertical_gap()),
            overbar_rule_thickness: v(k.overbar_rule_thickness()),
            overbar_extra_ascender: v(k.overbar_extra_ascender()),
            underbar_vertical_gap: v(k.underbar_vertical_gap()),
            underbar_rule_thickness: v(k.underbar_rule_thickness()),
            underbar_extra_descender: v(k.underbar_extra_descender()),
            radical_vertical_gap: v(k.radical_vertical_gap()),
            radical_display_style_vertical_gap: v(k.radical_display_style_vertical_gap()),
            radical_rule_thickness: v(k.radical_rule_thickness()),
            radical_extra_ascender: v(k.radical_extra_ascender()),
            radical_kern_before_degree: v(k.radical_kern_before_degree()),
            radical_kern_after_degree: v(k.radical_kern_after_degree()),
            radical_degree_bottom_raise_percent: f32::from(k.radical_degree_bottom_raise_percent()),
            min_connector_overlap: math
                .variants
                .map_or(0.0, |v| f32::from(v.min_connector_overlap)),
        };
        let upem = f32::from(face.units_per_em());
        let x_height = face
            .x_height()
            .map_or(c.accent_base_height, f32::from)
            .max(1.0);
        let lookups = |feature: &[u8; 4]| -> Arc<[u16]> {
            let tag = Tag::from_bytes(feature);
            face.tables()
                .gsub
                .and_then(|gsub| gsub.features.find(tag))
                .map(|f| f.lookup_indices.into_iter().collect::<Vec<_>>())
                .unwrap_or_default()
                .into()
        };
        let ssty = lookups(b"ssty");
        let dtls = lookups(b"dtls");
        let ccw = outer_counter_clockwise(&face);
        Ok(MathFont {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            bytes,
            index,
            upem,
            c,
            x_height,
            ccw,
            ssty,
            dtls,
        })
    }

    /// The font's design units per em.
    pub fn units_per_em(&self) -> f32 {
        self.upem
    }

    /// An identity of the font, for caches: two fonts read from the same
    /// bytes apart have different ones.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn data(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Static(b) => b,
            Bytes::Shared(b) => b,
        }
    }

    /// The font parsed for reading glyphs.
    pub(crate) fn face(&self) -> Face<'_> {
        Face::parse(self.data(), self.index).expect("read once at construction")
    }
}

/// What the layout asks of a font's glyphs, over one parse of it.
pub(crate) struct Glyphs<'f> {
    pub face: Face<'f>,
    pub font: &'f MathFont,
}

impl<'f> Glyphs<'f> {
    pub fn new(font: &'f MathFont) -> Self {
        Glyphs {
            face: font.face(),
            font,
        }
    }

    pub fn glyph(&self, c: char) -> Option<GlyphId> {
        self.face.glyph_index(c)
    }

    pub fn advance(&self, g: GlyphId) -> f32 {
        f32::from(self.face.glyph_hor_advance(g).unwrap_or(0))
    }

    pub fn ink(&self, g: GlyphId) -> Ink {
        self.face
            .glyph_bounding_box(g)
            .map_or(Ink::default(), |r| Ink {
                x_min: f32::from(r.x_min),
                y_min: f32::from(r.y_min),
                x_max: f32::from(r.x_max),
                y_max: f32::from(r.y_max),
            })
    }

    fn info(&self) -> Option<ttf_parser::math::GlyphInfo<'f>> {
        self.face.tables().math?.glyph_info
    }

    pub fn italic(&self, g: GlyphId) -> f32 {
        self.info()
            .and_then(|i| i.italic_corrections)
            .and_then(|v| v.get(g))
            .map_or(0.0, |v| f32::from(v.value))
    }

    pub fn top_accent(&self, g: GlyphId) -> Option<f32> {
        self.info()
            .and_then(|i| i.top_accent_attachments)
            .and_then(|v| v.get(g))
            .map(|v| f32::from(v.value))
    }

    /// Whether the font marks `g` an extended shape, whose scripts sit as
    /// on a tall box rather than a letter.
    pub fn extended(&self, g: GlyphId) -> bool {
        self.info()
            .and_then(|i| i.extended_shapes)
            .is_some_and(|c| c.contains(g))
    }

    /// The cut-in kern at `corner` of `g` for a script reaching to `height`
    /// font units above the baseline.
    pub fn kern(&self, g: GlyphId, corner: Corner, height: f32) -> f32 {
        let Some(info) = self
            .info()
            .and_then(|i| i.kern_infos)
            .and_then(|k| k.get(g))
        else {
            return 0.0;
        };
        let kern = match corner {
            Corner::TopRight => info.top_right,
            Corner::BottomRight => info.bottom_right,
        };
        let Some(kern) = kern else {
            return 0.0;
        };
        let mut at = 0u16;
        while at < kern.count() {
            match kern.height(at) {
                Some(h) if height >= f32::from(h.value) => at += 1,
                _ => break,
            }
        }
        kern.kern(at).map_or(0.0, |v| f32::from(v.value))
    }

    /// The prepared sizes of `g` along an axis, each with its length, in
    /// order of size, and its assembly when it has one.
    pub fn construction(
        &self,
        g: GlyphId,
        vertical: bool,
    ) -> Option<ttf_parser::math::GlyphConstruction<'f>> {
        let variants = self.face.tables().math?.variants?;
        let constructions = if vertical {
            variants.vertical_constructions
        } else {
            variants.horizontal_constructions
        };
        constructions.get(g)
    }

    /// The parts of an assembly.
    pub fn parts(assembly: &ttf_parser::math::GlyphAssembly<'_>) -> Vec<Part> {
        assembly
            .parts
            .into_iter()
            .map(|p| Part {
                glyph: p.glyph_id,
                start_connector: f32::from(p.start_connector_length),
                end_connector: f32::from(p.end_connector_length),
                full_advance: f32::from(p.full_advance),
                extender: p.part_flags.extender(),
            })
            .collect()
    }

    /// The script alternate of `g` for script depth `depth` (1 a script,
    /// 2 a script's script), or `g` when the font has none.
    pub fn script(&self, g: GlyphId, depth: u16) -> GlyphId {
        if depth == 0 {
            return g;
        }
        substitute(&self.face, &self.font.ssty, g, depth - 1).unwrap_or(g)
    }

    /// The dotless form of `g`, for a letter under an accent.
    pub fn dotless(&self, g: GlyphId) -> GlyphId {
        substitute(&self.face, &self.font.dtls, g, 0).unwrap_or(g)
    }
}

/// `g` through the single or alternate substitutions of `lookups`, taking
/// alternate `alternate` (the last when there are fewer).
fn substitute(face: &Face<'_>, lookups: &[u16], g: GlyphId, alternate: u16) -> Option<GlyphId> {
    let gsub = face.tables().gsub?;
    for &index in lookups {
        let Some(lookup) = gsub.lookups.get(index) else {
            continue;
        };
        for i in 0..lookup.subtables.len() {
            let Some(table) = lookup.subtables.get::<SubstitutionSubtable>(i) else {
                continue;
            };
            match table {
                SubstitutionSubtable::Single(SingleSubstitution::Format1 { coverage, delta }) => {
                    if coverage.contains(g) {
                        return Some(GlyphId((i32::from(g.0) + i32::from(delta)) as u16));
                    }
                }
                SubstitutionSubtable::Single(SingleSubstitution::Format2 {
                    coverage,
                    substitutes,
                }) => {
                    if let Some(at) = coverage.get(g) {
                        return substitutes.get(at);
                    }
                }
                SubstitutionSubtable::Alternate(table) => {
                    if let Some(at) = table.coverage.get(g) {
                        let set = table.alternate_sets.get(at)?;
                        let count = set.alternates.len();
                        if count == 0 {
                            continue;
                        }
                        return set.alternates.get(alternate.min(count - 1));
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// Whether the outer contours of `face`'s outlines run counter-clockwise,
/// y up, read off its minus sign (or its first outlined letter).
fn outer_counter_clockwise(face: &Face<'_>) -> bool {
    struct Area {
        first: (f32, f32),
        last: (f32, f32),
        sum: f32,
    }
    impl ttf_parser::OutlineBuilder for Area {
        fn move_to(&mut self, x: f32, y: f32) {
            ttf_parser::OutlineBuilder::close(self);
            self.first = (x, y);
            self.last = (x, y);
        }
        fn line_to(&mut self, x: f32, y: f32) {
            self.sum += self.last.0 * y - x * self.last.1;
            self.last = (x, y);
        }
        fn quad_to(&mut self, _: f32, _: f32, x: f32, y: f32) {
            self.line_to(x, y);
        }
        fn curve_to(&mut self, _: f32, _: f32, _: f32, _: f32, x: f32, y: f32) {
            self.line_to(x, y);
        }
        fn close(&mut self) {
            let (x, y) = self.first;
            self.line_to(x, y);
        }
    }
    for c in ['−', '-', 'l', 'I', 'o'] {
        let Some(g) = face.glyph_index(c) else {
            continue;
        };
        let mut area = Area {
            first: (0.0, 0.0),
            last: (0.0, 0.0),
            sum: 0.0,
        };
        if face.outline_glyph(g, &mut area).is_some() {
            ttf_parser::OutlineBuilder::close(&mut area);
            if area.sum != 0.0 {
                return area.sum > 0.0;
            }
        }
    }
    true
}
