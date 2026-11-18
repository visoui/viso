//! Layout against the font's MATH constants: formulas set one pixel per
//! font unit, so every shift, gap and thickness reads in the units the
//! table gives it in.

use ttf_parser::GlyphId;

use crate::alphabet::styled;
use crate::font::{Constants, Glyphs, MathFont};
use crate::parse::Variant;
use crate::typeset::{GlyphClip, MathGlyph, Typeset, typeset};

/// Slack for float rounding, in font units.
const EPS: f32 = 0.01;

fn font() -> &'static MathFont {
    MathFont::bundled()
}

fn c() -> Constants {
    font().c
}

/// Set `source` one pixel per font unit.
fn set(source: &str, display: bool) -> Typeset {
    typeset(source, font(), font().units_per_em(), display)
}

fn em() -> f32 {
    font().units_per_em()
}

/// A glyph's ink as placed: `(left, top, right, bottom)`, y down.
fn ink(g: &MathGlyph) -> (f32, f32, f32, f32) {
    let i = Glyphs::new(font()).ink(GlyphId(g.glyph));
    let k = g.size / em();
    (
        g.x + i.x_min * k,
        g.y - i.y_max * k,
        g.x + i.x_max * k,
        g.y - i.y_min * k,
    )
}

fn top(g: &MathGlyph) -> f32 {
    ink(g).1
}

fn bottom(g: &MathGlyph) -> f32 {
    ink(g).3
}

fn base_glyph(c: char) -> u16 {
    Glyphs::new(font()).glyph(c).unwrap().0
}

/// The glyph of a letter as math sets it: in italic.
fn letter(c: char) -> u16 {
    base_glyph(styled(c, Variant::Italic))
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= EPS
}

#[test]
fn font_has_the_constants_tex_needs() {
    let c = c();
    assert_eq!(em(), 1000.0);
    assert!(c.axis_height > 0.0);
    assert!(c.fraction_rule_thickness > 0.0);
    assert!(c.script_scale > c.script_script_scale && c.script_scale < 1.0);
    assert!(c.display_operator_min_height > em());
}

#[test]
fn display_fraction_takes_display_shifts_and_gaps() {
    let c = c();
    let t = set(r"\frac{x}{y}", true);
    assert_eq!(t.rules.len(), 1);
    let bar = t.rules[0];
    assert!(close(bar.h, c.fraction_rule_thickness));
    assert!(close(bar.y + bar.h / 2.0, -c.axis_height));
    let [num, den] = [&t.glyphs[0], &t.glyphs[1]];
    assert!(num.y < bar.y && den.y > 0.0);
    assert!(close(num.size, em()) && close(den.size, em()));
    assert!(num.y <= -c.fraction_numerator_display_style_shift_up + EPS);
    assert!(bottom(num) <= bar.y - c.fraction_num_display_style_gap_min + EPS);
    assert!(den.y >= c.fraction_denominator_display_style_shift_down - EPS);
    assert!(top(den) >= bar.y + bar.h + c.fraction_denom_display_style_gap_min - EPS);
    // The bar overhangs neither side: the null delimiter space pads it.
    assert!(bar.x > 0.0 && bar.x + bar.w < t.width);
}

#[test]
fn text_fraction_sets_its_parts_in_script_size() {
    let c = c();
    let t = set(r"\frac{x}{y}", false);
    let bar = t.rules[0];
    let [num, den] = [&t.glyphs[0], &t.glyphs[1]];
    assert!(close(num.size, em() * c.script_scale));
    assert!(close(den.size, em() * c.script_scale));
    assert!(num.y <= -c.fraction_numerator_shift_up + EPS);
    assert!(bottom(num) <= bar.y - c.fraction_numerator_gap_min + EPS);
    assert!(den.y >= c.fraction_denominator_shift_down - EPS);
    assert!(top(den) >= bar.y + bar.h + c.fraction_denominator_gap_min - EPS);
}

#[test]
fn binomial_stacks_without_a_bar() {
    let c = c();
    let t = set(r"\binom{n}{k}", true);
    assert!(t.rules.is_empty());
    let n = t
        .glyphs
        .iter()
        .find(|g| g.y < 0.0 && g.size == em())
        .unwrap();
    let k = t
        .glyphs
        .iter()
        .find(|g| g.y > 0.0 && g.size == em())
        .unwrap();
    assert!(n.y <= -c.stack_top_display_style_shift_up + EPS);
    assert!(k.y >= c.stack_bottom_display_style_shift_down - EPS);
    assert!(top(k) - bottom(n) >= c.stack_display_style_gap_min - EPS);
    // Delimited: the parentheses are wider than the stack alone.
    assert!(t.glyphs.len() >= 4);
}

#[test]
fn superscript_shifts_up_and_scales_down() {
    let c = c();
    let t = set("x^2", false);
    let (x, two) = (&t.glyphs[0], &t.glyphs[1]);
    assert!(close(x.size, em()));
    assert!(close(two.size, em() * c.script_scale));
    assert!(two.y <= -c.superscript_shift_up + EPS);
    assert!(bottom(two) <= -c.superscript_bottom_min + EPS);
    // The script sits past its base's advance and is followed by the
    // space after a script.
    assert!(two.x >= x.x + Glyphs::new(font()).advance(GlyphId(x.glyph)) - EPS);
    assert!(t.width >= ink(two).2 + c.space_after_script * c.script_scale - 1.0);
}

#[test]
fn cramped_superscript_sits_lower() {
    let c = c();
    let free = set("x^2", false).glyphs[1].y;
    let cramped = set(r"\sqrt{x^2}", false);
    let two = cramped
        .glyphs
        .iter()
        .find(|g| g.size < em() && g.y < 0.0)
        .unwrap();
    assert!(two.y >= free - EPS);
    assert!(two.y <= -c.superscript_shift_up_cramped + EPS);
}

#[test]
fn subscript_shifts_down() {
    let c = c();
    let t = set("x_1", false);
    let one = &t.glyphs[1];
    assert!(one.y >= c.subscript_shift_down - EPS);
    assert!(top(one) >= -c.subscript_top_max - EPS);
}

#[test]
fn sub_and_superscript_keep_their_gap() {
    let c = c();
    let t = set("x_1^2", false);
    let sup = t.glyphs.iter().find(|g| g.y < 0.0).unwrap();
    let sub = t.glyphs.iter().find(|g| g.y > 0.0).unwrap();
    assert!(top(sub) - bottom(sup) >= c.sub_superscript_gap_min - EPS);
    assert!(
        bottom(sup) <= -c.superscript_bottom_max_with_subscript + EPS || {
            // Pushed up only as far as the gap needs.
            top(sub) - bottom(sup) <= c.sub_superscript_gap_min + EPS
        }
    );
}

#[test]
fn script_of_a_script_takes_the_second_scale() {
    let c = c();
    let t = set("x^{y^z}", false);
    let z = t.glyphs.last().unwrap();
    assert!(close(z.size, em() * c.script_script_scale));
    let s = set(r"\scriptscriptstyle x", false);
    assert!(close(s.glyphs[0].size, em() * c.script_script_scale));
}

#[test]
fn radical_keeps_its_gap_and_rule() {
    let c = c();
    for (display, gap) in [
        (false, c.radical_vertical_gap),
        (true, c.radical_display_style_vertical_gap),
    ] {
        let t = set(r"\sqrt{x}", display);
        assert_eq!(t.rules.len(), 1, "display {display}");
        let bar = t.rules[0];
        assert!(close(bar.h, c.radical_rule_thickness));
        let x = t.glyphs.iter().find(|g| g.glyph == letter('x')).unwrap();
        assert!(top(x) - (bar.y + bar.h) >= gap - EPS, "display {display}");
        assert!(t.ascent >= -bar.y + c.radical_extra_ascender - EPS);
        // The bar starts where the sign ends and spans the body.
        assert!(bar.x + bar.w >= ink(x).2 - EPS);
    }
}

#[test]
fn radical_index_sits_raised_before_the_sign() {
    let c = c();
    let t = set(r"\sqrt[3]{x}", false);
    let three = t.glyphs.iter().find(|g| g.size < em()).unwrap();
    let sign = t
        .glyphs
        .iter()
        .find(|g| g.size == em() && g.glyph != letter('x'))
        .unwrap();
    assert!(three.x >= c.radical_kern_before_degree - EPS);
    assert!(three.y < 0.0);
    assert!(ink(three).2 > ink(sign).0, "the index overlaps the sign");
}

#[test]
fn display_operator_grows_and_takes_limits() {
    let c = c();
    let t = set(r"\sum_{i=1}^{n}", true);
    let op = t.glyphs.iter().find(|g| g.size == em()).unwrap();
    let (_, op_top, _, op_bottom) = ink(op);
    assert!(op_bottom - op_top >= c.display_operator_min_height - 1.0);
    assert!(
        close((op_top + op_bottom) / 2.0, -c.axis_height) || {
            // Centered on the axis up to the glyph's own asymmetry.
            ((op_top + op_bottom) / 2.0 + c.axis_height).abs() < 0.05 * em()
        }
    );
    let n = t
        .glyphs
        .iter()
        .find(|g| g.size < em() && g.y < op_top)
        .unwrap();
    let low: Vec<_> = t
        .glyphs
        .iter()
        .filter(|g| g.size < em() && g.y > 0.0)
        .collect();
    assert_eq!(low.len(), 3, "i, = and 1 below");
    assert!(op_top - bottom(n) >= c.upper_limit_gap_min - EPS);
    assert!(op_top - n.y >= c.upper_limit_baseline_rise_min - EPS);
    for g in low {
        assert!(top(g) - op_bottom >= c.lower_limit_gap_min - 1.0);
    }
    // Inline, the same operator takes its scripts beside it.
    let inline = set(r"\sum_{i=1}^{n}", false);
    let op = inline.glyphs.iter().find(|g| g.size == em()).unwrap();
    assert!(
        inline
            .glyphs
            .iter()
            .filter(|g| g.size < em())
            .all(|g| g.x > op.x)
    );
}

#[test]
fn atoms_space_by_class() {
    let mu = em() / 18.0;
    // Binary and relation spacing in text style, none in scripts.
    let bin = set("a+b", false).width - set("a{+}b", false).width;
    assert!(close(bin, 8.0 * mu), "{bin}");
    let rel = set("a=b", false).width - set("a{=}b", false).width;
    assert!(close(rel, 10.0 * mu), "{rel}");
    let script = set("x^{a+b}", false).width - set("x^{a{+}b}", false).width;
    assert!(close(script, 0.0), "{script}");
    // A leading `+` is unary: an ordinary atom with no space.
    let lead = set("+b", false).width - set("{+}b", false).width;
    assert!(close(lead, 0.0), "{lead}");
    // Spacing commands give their widths.
    let quad = set(r"a\quad b", false).width - set("ab", false).width;
    assert!(close(quad, em()), "{quad}");
    let thin = set(r"a\,b", false).width - set("ab", false).width;
    assert!(close(thin, 3.0 * mu), "{thin}");
}

#[test]
fn delimiters_grow_to_cover_their_body() {
    let c = c();
    let plain = set("(x)", false);
    let paren = |t: &Typeset| -> f32 {
        let leftmost = t.glyphs.iter().min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
        let (_, top, _, bottom) = ink(leftmost);
        bottom - top
    };
    let small = paren(&plain);
    let tall = set(r"\left( \frac{a}{b} \right)", true);
    let body = tall.ascent.max(tall.descent);
    assert!(paren(&tall) > small);
    // TeX's delimiter rule: at least 901/1000 of twice the body's reach
    // from the axis, or at most 0.5 em short of it.
    let reach = (tall.ascent - c.axis_height).max(tall.descent + c.axis_height) * 2.0;
    assert!(
        paren(&tall) >= (reach * 0.901).min(reach - 0.5 * em()) - 1.0,
        "{body}"
    );
}

#[test]
fn tall_delimiters_assemble_from_abutting_pieces() {
    let t = set(
        r"\left( \begin{matrix} a \\ b \\ c \\ d \\ e \\ f \\ g \end{matrix} \right)",
        true,
    );
    let mut rows: Vec<(f32, f32)> = t
        .glyphs
        .iter()
        .filter(|g| g.x < 1.0)
        .filter_map(|g| match g.clip {
            Some(GlyphClip::Rows(lo, hi)) => Some((lo, hi)),
            _ => None,
        })
        .collect();
    assert!(rows.len() >= 3, "top, extender and bottom");
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in rows.windows(2) {
        assert!(close(pair[0].1, pair[1].0), "pieces abut: {pair:?}");
    }
    // The assembly reaches as far as the matrix does.
    let span = rows.last().unwrap().1 - rows[0].0;
    assert!(span >= (t.ascent + t.descent) * 0.9);
}

#[test]
fn accents_attach_at_their_points_and_base_height() {
    let c = c();
    let g = Glyphs::new(font());
    let attach = |m: &MathGlyph| {
        g.top_accent(GlyphId(m.glyph))
            .unwrap_or(g.advance(GlyphId(m.glyph)) / 2.0)
    };
    // A short base: the accent stays where it is drawn.
    let t = set(r"\hat{x}", false);
    let (x, hat) = (&t.glyphs[0], &t.glyphs[1]);
    assert!(close(hat.x + attach(hat), x.x + attach(x)));
    assert!(close(hat.y, 0.0));
    // A tall one lifts it by how far the base rises past the accent base
    // height.
    let t = set(r"\hat{A}", false);
    let (a, hat) = (&t.glyphs[0], &t.glyphs[1]);
    let h = -top(a);
    assert!(
        close(hat.y, -(h - c.accent_base_height).max(0.0)),
        "{}",
        hat.y
    );
    // An accented i loses its dot.
    let t = set(r"\hat{i}", false);
    assert_ne!(t.glyphs[0].glyph, letter('i'));
}

#[test]
fn bars_take_their_gap_and_thickness() {
    let c = c();
    let t = set(r"\overline{x}", false);
    let bar = t.rules[0];
    assert!(close(bar.h, c.overbar_rule_thickness));
    assert!(
        close(top(&t.glyphs[0]) - (bar.y + bar.h), c.overbar_vertical_gap) || {
            // The gap is from the box's height, at least the ink's.
            top(&t.glyphs[0]) - (bar.y + bar.h) >= c.overbar_vertical_gap - EPS
        }
    );
    assert!(t.ascent >= -bar.y + c.overbar_extra_ascender - EPS);
    let t = set(r"\underline{x}", false);
    let bar = t.rules[0];
    assert!(close(bar.h, c.underbar_rule_thickness));
    assert!(bar.y >= c.underbar_vertical_gap - EPS);
    assert!(t.descent >= bar.y + bar.h + c.underbar_extra_descender - EPS);
}

#[test]
fn extensible_arrow_spans_its_label() {
    let t = set(r"\xrightarrow{\text{a long label}}", false);
    let label: Vec<_> = t
        .glyphs
        .iter()
        .filter(|g| g.y < -1.0 && g.size < em())
        .collect();
    assert!(!label.is_empty());
    let right = label.iter().map(|g| ink(g).2).fold(f32::MIN, f32::max);
    let left = label.iter().map(|g| ink(g).0).fold(f32::MAX, f32::min);
    assert!(t.width > right - left);
    let shaft_right = t
        .glyphs
        .iter()
        .filter(|g| g.size == em())
        .map(|g| ink(g).2)
        .fold(f32::MIN, f32::max);
    assert!(shaft_right >= right);
}

#[test]
fn matrix_rows_are_centered_on_the_axis() {
    let c = c();
    let t = set(r"\begin{matrix} a \\ b \end{matrix}", true);
    let middle = (t.descent - t.ascent) / 2.0;
    assert!((middle + c.axis_height).abs() < 0.1 * em(), "{middle}");
    let cases = set(
        r"\begin{cases} 1 & x > 0 \\ 0 & \text{else} \end{cases}",
        true,
    );
    assert!(cases.glyphs.len() > 6);
}
