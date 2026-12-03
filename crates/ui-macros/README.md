# viso-ui-macros

The `ui!`, `component!`, `view!` and `asset!` macros of Viso. They run the
`.vs` compiler, [`viso-dsl`](https://crates.io/crates/viso-dsl), at Rust
compile time and expand to a static builder of the view, so nothing is
parsed at run time. Errors in the `.vs` source are reported as compile
errors.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports these
macros and the crates their expansion uses; do not depend on this one
directly.

```rust
use viso::{component, ui, view};

// A stateless view fragment.
let fragment = ui! { Column { Text("Save") { align: center } } };

// One component: a struct of its states with `build(cx)`.
component! { Counter { state count = 0; view { Text("{count}") } } }

// The component of a .vs file beside this one, rebuilt when the file changes.
let counter = view!("counter.vs");
```

- `ui!` expands to a closure that mounts a view fragment.
- `component!` expands to a struct holding the component's states, with
  `build(cx)` allocating them and mounting the view.
- `view!` compiles a `.vs` file, resolved relative to the invoking file, and
  expands to a closure that mounts its exported component.
- `asset!("images/logo.png")` checks that a file under the package's
  `assets/` exists and is an image, an SVG or a video, and embeds it.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
