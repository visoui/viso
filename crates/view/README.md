# viso-view

The runtime of a compiled Viso view. A `.vs` component's handlers compile to
chunks of a behavior module; this crate mounts one instance of the component
per view (`ViewHost`), mirrors its states into the UI state store so
bindings see every write, and installs the node event handlers that turn an
input sample into the view's event and run its handler. The `view!` macro,
hot reload and the release package all go through it, so a handler runs the
same way in each.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, whose `view!` macro and app
driver use this one; depend on it directly only to give `.vs` views
Rust widgets or a session of your own, or to load compiled view packages
yourself.

- `load_view`, `load_view_with` and `load_static_view` validate and mount a
  compiled `ViewPackage`; `load_static_view` reads a blob that outlives the
  program (embedded with `include_bytes!`, in mapped flash) in place.
- `RustWidget` and `WidgetImpl` implement a widget a native library
  declares for `.vs` views; `WidgetEvents` reports its events to the view's
  handlers, and `check_widgets` checks the implementations against the
  declarations.
- `SessionHost` and `register_session_host` start the session a native
  library runs on a view root; the host fills the view's reads of it from the
  `ViewSession`.
- `install_persistence`, `install_clipboard` and `install_timers` give the
  views of a thread the store their `@persist` states use, the clipboard and
  their timers; `set_theme` sets the `theme` they read, `default_theme`
  where none is set.

The `vm` feature (on by default) includes the behavior interpreter. Without
it every chunk a view runs must come compiled to Rust.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
