# viso-latex

LaTeX math for Viso apps. `parse` reads a formula's source, the layout sets it
as TeX does with the distances of an OpenType math font, and the result is
drawn as a retained drawing, alone or inline in a line of text. It is an
optional extra for [Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate.

```rust
use viso::widgets::markdown;
use viso_latex::{LatexMath, math};

// A formula as one node.
math(r"\frac{-b \pm \sqrt{b^2-4ac}}{2a}").display().font_size(20.0).build(cx);

// A Markdown document's `$…$` and `$$…$$`.
markdown("Euler: $e^{i\\pi} + 1 = 0$.").math(LatexMath::new()).build(cx);
```

The parser reads the math of LaTeX and amsmath: fractions and binomials,
radicals with an index, scripts and limits, `\left … \middle … \right` and
`\big` to `\Bigg`, matrices, `array`, `cases`, `aligned`, `gathered` and
`\substack`, accents, braces over and under, `\overset` and `\underset`,
operator names and large operators, the math alphabets, `\text`, spacing,
`\color` and `\textcolor`, `\phantom`, `\boxed`, `\not`, `\pmod`, the
extensible arrows, Greek and the symbols of `amssymb`. It never fails: what
it cannot read it reports in `Formula::errors` and shows as written.

- `math` builds a formula as one node, sized to it and aligned on its
  baseline, and read aloud as words (`speak`) unless given a `label`.
- `LatexMath` sets the formulas of a `Document` from `viso::widgets`, scaled
  to its text (`scale`).
- `math_box` lays a formula out once per source, font, size and color and
  keeps the result, so building a view again parses and lays out nothing.
  `typeset` gives the glyphs and rules alone.
- The layout keeps TeX's four sizes and their cramped forms and its spacing
  of atoms by class, and reads every distance from the font's MATH table.
  Delimiters, radicals, braces, accents and arrows grow through the font's
  size variants and glyph assemblies.

The default `font` feature builds in New Computer Modern Math (1.1 MB, parsed
on first use; it is under the GUST Font License, included in `fonts/`).
Without it, hand the app's own OpenType math font to `MathFont::new` and give
it to each formula with `Math::font` or to `LatexMath::with_font`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
