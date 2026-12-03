# viso-diag

Source spans and the diagnostic type the Viso compilers report in. The `.vs`
compiler and the shader compiler both emit `Diagnostic`, so the `viso` CLI
and the language server read one type whichever compiler raised it.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need; depend on this one directly only to build tooling that reads or
reports Viso diagnostics.

A `Diagnostic` has a `Severity`, a stable code, a primary span, related
spans with labels, what was expected and what was found, free-form notes, and
suggested fixes (`Fix`, made of `TextEdit`s, each marked with an
`Applicability`).

```rust
use viso_diag::{Diagnostic, TextRange, TextSize};

let at = TextRange::new(TextSize::new(4), TextSize::new(9));
let diag = Diagnostic::error("E2001", at, "cannot find `count` in this scope")
    .with_note("declare it with `state count = 0;`");
```

`span` holds byte offsets and ranges (`TextSize`, `TextRange`) and a
`LineIndex` that turns an offset into a line and column, counted in UTF-8
bytes, Unicode scalars or UTF-16 units.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
