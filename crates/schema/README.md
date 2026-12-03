# viso-schema

The data the Viso `.vs` compiler hands to the runtime. The compiler
([`viso-dsl`](https://crates.io/crates/viso-dsl), the language server,
`viso check`) produces these types and the UI runtime consumes them, so
neither links the other: the compiler builds without GPU, platform or
runtime code. Each type is plain data with its binary codec and the small
pure functions that define its meaning.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need, and the runtime crates re-export these types; depend on this one
directly only to produce or read compiled views outside the compiler and
runtime.

It holds:

- `view`: the view package a compiled view with behavior carries to the
  runtime that mounts it, and `aot`, the compact release package format.
- `widget` and `widgets`: native widget declarations, with their properties,
  events and slots, and the standard widget library's schema.
- The layout vocabulary (`Axis`, `Align`, `Justify`, `Inset`, `Length`)
  and the environment a view reads as `env`.
- Identity and state: `StableId` for declarations, `StateKey` and
  `StateValue`, and what a hot reload carries across a rebuilt tree
  (`carry`, `retype`).
- `DirtyClass` invalidation classes, component effects, `Interaction`
  states, accessibility roles and live regions (`Role`, `LiveRegion`), and
  resource identity (`ResourceId`).

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
