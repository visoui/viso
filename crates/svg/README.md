# viso-svg

An SVG parser for Viso. It reads an SVG or SVGZ file once into a normalized
vector document, `tree::Tree`, with no renderer attached, so a tool can check
an SVG asset without linking one.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they need
and draws SVG through [`viso-render`](https://crates.io/crates/viso-render);
depend on this one directly only to read SVG documents in your own code.

```rust
let tree = viso_svg::parse(&std::fs::read("icon.svg")?)?;
let (width, height) = tree.size;
println!("{width} x {height}, viewBox {:?}", tree.view_box);
```

In the tree:

- Shapes are paths. `<use>`, `<symbol>` and `<switch>` are expanded, and
  units and percentages are resolved.
- Paint servers, clip paths, masks, markers and filters are in the user space
  of the element that refers to them.
- CSS style sheets are cascaded onto the elements.
- SMIL animation (`<animate>`, `<animateTransform>`, `<set>`) is read into
  animations that can be sampled at any time without parsing again.

`parse_with` takes a `Resources` from the host. Its `fetch` reads external
resources (`<image href>`, a `<use>` of another file), and its `shape` shapes
the runs `<text>` draws. The text is then laid out here into paths, so it
takes paint, clips, masks and filters as any shape does. With `parse`, or a
host that shapes nothing, no text is drawn.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
