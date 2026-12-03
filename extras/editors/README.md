# viso-editors

Editors of structured values and rich text for Viso apps: a color ramp's
stops, a curve through control points, a cubic-Bézier easing, a step
sequencer's pattern, a kanban board's cards, and a rich text editor of blocks
and marks with a WYSIWYG Markdown mode. It is an optional extra for
[Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate.

```rust
use viso_editors::{GradientStop, ease_editor, gradient_editor, markdown_editor};

let fill = gradient_editor("Fill")
    .stops([GradientStop::new(0.0, Rgba::new(1.0, 0.0, 0.0, 1.0)), GradientStop::new(1.0, Rgba::new(0.0, 0.0, 1.0, 1.0))])
    .size(Sizing::fixed(300.0, 56.0))
    .on_change(|_ev, stops| {
        // The stops, in order along the ramp.
    })
    .build(cx);
ease_editor("Easing").on_change(|_ev, curve| { /* a CubicBezier */ }).build(cx);
let notes = markdown_editor("# Notes\n\nSome *emphasis* and a [link](https://viso.im).").build(cx);
```

Each editor is a builder that builds into a `BuildCx` and returns a `Copy`
handle, an id alone, that reads and writes what it edits: `fill.stops(cx)`,
`fill.set_color(w, 0, color)`, `notes.markdown(cx)`. The drawn editors redraw
only when what they show changes, and a drag follows the pointer in the frame
it moves. Every part a pointer edits has a keyboard equivalent and is exposed
to assistive technology.

- `gradient_editor`: color stops along a ramp, with `sample_gradient` to read
  the color at a place along it in linear light.
- `curve_editor`: a `MonotoneCurve` through `CurvePoint`s, which `sample`s
  like the curve it draws.
- `ease_editor`: a cubic-Bézier easing with its two control points, an
  optional preview and `EasePreset` buttons (the CSS `ease`, `ease-in`,
  `ease-out`, `ease-in-out` and `linear` curves).
- `step_sequencer`: tracks by steps, with per-cell velocity and a playhead
  (`set_playhead`).
- `kanban`: columns of cards the app builds from their `CardId`, moved by
  pointer or keyboard, with each move announced and reported to `on_move`.
- `rich_text_editor` and `markdown_editor`: paragraphs, headings, list and
  task items, quotes, code blocks and rules, with bold, italic, underline,
  strikethrough, code, links and colors. The keyboard edits as a text field
  does, text arrives through the input method, and copy and paste work as
  plain text or Markdown. The Markdown editor reads a CommonMark subset and
  writes it back so it reads again as the same blocks; an edit reparses only
  the blocks it touches. `RichText` and `MarkdownSource` are plain data and
  work without a view.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
