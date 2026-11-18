//! LaTeX math: formulas read from their source, laid out as TeX lays them
//! out with the distances of an OpenType math font, and drawn as retained
//! drawings — alone, or in a text's line as an inline box.
//!
//! [`parse`] reads the math of LaTeX and amsmath: fractions (`\frac`,
//! `\dfrac`, `\binom`, `\genfrac`, `\over`), radicals with an index, scripts
//! and limits (`\limits`, `\nolimits`, primes), `\left … \middle … \right`
//! and `\big` to `\Bigg`, the matrices, `array`, `cases`, `aligned`,
//! `gathered` and `\substack`, accents (`\hat` to `\widetilde` and the
//! arrows over and under), braces and brackets over and under with their
//! labels, `\overset` and `\underset`, operator names and large operators,
//! the math alphabets (`\mathbb`, `\mathcal`, `\mathfrak`, `\mathbf`,
//! `\boldsymbol`, `\mathsf`, `\mathtt`…), `\text` with math in it, the
//! spacing commands and lengths, `\color` and `\textcolor`, `\phantom`,
//! `\boxed`, `\not`, `\pmod`, the extensible arrows `\xrightarrow` and
//! their kin, and Greek and the symbols of `amssymb`. It never fails: what
//! it cannot read it reports, and shows as written.
//!
//! The layout keeps TeX's four sizes and their cramped forms, its spacing
//! of atoms by class, and reads every distance from the font's MATH table:
//! fractions' and stacks' shifts and gaps, scripts' shifts, drops and cut-in
//! kerns, limits' gaps, radicals' gaps and index placement, accents'
//! attachment points, and delimiters, radicals, braces, accents and arrows
//! grown through the font's size variants and glyph assemblies. Scripts take
//! the font's script alternates, and accented `i` and `j` their dotless
//! forms.
//!
//! A formula's glyphs and rules ([`Typeset`]) fill as one path per color, so
//! a grown delimiter's pieces and a radical's sign and bar join as one
//! shape. [`math_box`] makes it once per source, font, size and color and
//! keeps it, so building a view again parses and lays out nothing.
//!
//! [`math`] draws a formula as a node; [`LatexMath`] sets a Markdown
//! document's `$…$` and `$$…$$`. The font built in is New Computer Modern
//! Math (`fonts/`, its license beside it), parsed the first time a formula
//! is set; another OpenType math font can be given instead.
//!
//! ```
//! use viso_latex::{MathFont, MathStyle, math_box, parse};
//!
//! let formula = parse(r"\sum_{k=1}^n k = \frac{n(n+1)}{2}");
//! assert!(formula.errors.is_empty());
//! let made = math_box(
//!     r"\sum_{k=1}^n k = \frac{n(n+1)}{2}",
//!     MathFont::bundled(),
//!     MathStyle { display: true, ..MathStyle::default() },
//! );
//! assert!(made.width > 0.0 && made.ascent > made.descent);
//! ```

mod alphabet;
mod font;
mod layout;
mod parse;
mod speech;
mod symbols;
mod typeset;
mod widget;

pub use font::{FontError, MathFont};
pub use parse::{
    Array, ArrayKind, ColumnAlign, Dim, ErrorKind, Formula, Level, Limits, Node, ParseError, Row,
    Unit, Variant, parse,
};
pub use speech::speak;
pub use symbols::Class;
pub use typeset::{GlyphClip, MathBox, MathGlyph, MathRule, MathStyle, Typeset, math_box, typeset};
pub use widget::{LatexMath, Math, math};
