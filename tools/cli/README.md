# viso-cli

The `viso` command: create, run, check, test, inspect and package
[Viso](https://viso.im) apps.

```bash
cargo install viso-cli
viso new my_app             # or --template game, web, library, workspace
cd my_app
viso run                    # build, launch, and hot reload on every save
```

`viso run` applies each saved `.vs` edit to the running app with its state
kept, and rebuilds and restarts it, state carried over, after a Rust edit.
`viso run ios` and `viso run android` do the same on the iOS Simulator and the
Android Emulator, and `viso serve` in the browser.

## Commands

| Group | Commands |
|---|---|
| Project | `new`, `doctor` (what this machine has for each target), `config` |
| Mobile environment | `android`, `ios`: the SDKs, simulator runtimes and device profiles `viso run` uses |
| Develop | `run`, `build`, `serve` |
| Language | `fmt`, `check`, `schema`, `explain` (a diagnostic code), `dump` (the compiler's IRs), `lsp` |
| Test and debug | `test`, `snapshot`, `preview`, `inspect`, `profile`, `game` |
| Delivery | `package` (signed `.app`/`.dmg`, `.ipa`, APK and app bundle, MSIX, archives), `export` (HTML and CSS, or a SolidJS component) |
| Maintenance | `clean`, `completion` |

`viso <command> --help` describes each with examples. Every command takes
`--json` and then writes one JSON event per line, for editors, CI and coding
agents; `viso inspect` reads the running app's nodes, layout, bindings and
draw batches and drives it with scripted input.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
