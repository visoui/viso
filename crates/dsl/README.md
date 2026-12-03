# viso-dsl

The compiler for Viso's `.vs` UI language. It reads `.vs` source and
carries it through tokens, a lossless syntax tree, name resolution and the
module graph, type checking, and lowering to the view template, its
bindings and behavior bytecode, reporting every problem it finds as a
diagnostic.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need. The compiler is used by the `viso` CLI, the language server and the
`ui!`, `component!` and `view!` macros; depend on it directly only to build
Viso tooling of your own.

It provides:

- `syntax`: the tokenizer, the lossless green-tree syntax tree and
  incremental reparsing after an edit (`tokenize`, `parse`,
  `reparse_tokens`).
- `frontend`: one compile path for a view fragment, a single component and a
  whole `.vs` file (`compile_fragment`, `compile_component`,
  `compile_file`), each returning a `Compiled` with its diagnostics.
- `package`: loading every `.vs` file of a package as one module graph.
- `hotreload`: the plan that moves a running view to a new revision of its
  source.
- `format`: the `.vs` source formatter.
- `edit`: structured edits named by symbol and syntax identity rather than by
  line and column.
- `schema`, `dump` and `inspect`: the queries and IR dumps tools read.
- `export`: one-way exports of a compiled view to an HTML page or a SolidJS
  project.
- `assets`, `i18n` and `native_package`: a package's assets, message
  catalogs and native libraries.

The compiler works against widget schemas, not concrete widget types, so it
builds without GPU, platform or runtime code.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
