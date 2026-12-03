# viso-dom

The runtime of a Viso `web-dom` page. On that target a view becomes HTML
the reader's browser lays out, and the page's script keeps the DOM current.
What the view computes and does (each value a node shows, each handler,
effect and task) runs in this crate, on the behavior VM of
[`viso-behavior`](https://crates.io/crates/viso-behavior), inside the app
the page loads: the same module, natives and, in a release build, the same
compiled code as on every other target.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need; the code `view!` expands to and the generated page script use this
crate, and an app does not call it itself.

- `offer` takes the module `view!` embeds, its compiled code and its native
  libraries, and `Page::open` opens the view of the component a page mounts.
- The page script calls a handler-table entry with its arguments
  (`Page::transact`) and reads back, with `Page::take`, a `Batch` of the
  states the calls changed, the events they emitted, the tasks they started
  and what they asked of named nodes.
- In a `web-hybrid` build, part of the page is an island the renderer draws.
  The app and the page script share one page (`shared`), and `island` holds
  what crosses between the two.

The `vm` feature adds the bytecode interpreter, so a dev page can run a
module whose compiled code the app does not carry and reload `.vs` edits
without building the app again.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
