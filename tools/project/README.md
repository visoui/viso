# viso-project

Project discovery, configuration and build identity for the Viso tooling.
It is an internal part of the `viso` command-line tool (crate `viso-cli`)
and is not meant to be used on its own; install the tool instead:

```bash
cargo install viso-cli
```

It answers three questions for the tool:

- What project am I in? `Project::locate` walks up to a `Viso.toml`, or
  opens the one `--project` names.
- What is the resolved configuration? `config::resolve` applies the
  precedence layers (command-line flag, `VISO_*` environment variable,
  `Viso.toml` profile override, `Viso.toml` project default, framework
  default) and records, for every value, the layer it won from (and where
  in `Viso.toml`, or which variable); this is what `viso config show`
  reports. `settings` lists every key.
- What am I building, and where does it go? `BuildId` identifies the build,
  and `Layout` fixes every path under `target/viso/` and `dist/`.

It also holds the targets, profiles and artifact kinds, the simulator and
emulator profiles `viso run ios|android --device` takes, the advisory locks
on the cache, and the `Viso.toml` normalization of `viso fmt`.

It depends on no other Viso crate, so `viso --help` and `viso config show`
run without initializing any part of the framework. Nothing in it prints:
diagnostics come back as `ConfigDiagnostic` values with spans, and the
command decides whether they become text or JSON lines.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
