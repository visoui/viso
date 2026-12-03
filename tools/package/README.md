# viso-package

App packaging for the Viso tooling: it wraps a built app for a target that
cannot run a bare executable. It is an internal part of the `viso`
command-line tool (crate `viso-cli`) and is not meant to be used on its
own; install the tool instead:

```bash
cargo install viso-cli
```

What it does for the tool:

- `apple`: iOS `.app` bundles with their Info.plist, signed ad hoc for the
  simulator or with an identity and provisioning profile for a device, and
  macOS `.app` bundles with their icon.
- `android`: the Android SDK and NDK, the Cargo environment that links an
  app as the shared library the Java shell loads, and the signed APK.
- `web`: the `wasm-bindgen` glue, the page that loads it and the files a
  server hands out.
- `windows`: the icon and version linked into the executable, the MSIX and
  the signature of both.
- `linux`: the desktop entry that launches the app.
- `archive`: the zip and tar a package ships in, the same bytes for the
  same files.
- `fragment`: what the packages an app links carry for its platform
  (manifest entries, Info.plist keys, entitlements, service worker code),
  merged into the app's own; `plist` reads, merges and writes property
  lists.

Each step runs the platform's own tool through the runner the caller
installs (`run_tools_with`); a failure is a message naming the tool and
what it said.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
