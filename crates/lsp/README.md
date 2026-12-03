# viso-lsp

The formatter and language server for [Viso](https://viso.im) `.vs` files. It
gives an editor formatting, completion, hover, goto-definition,
find-references, rename, code actions and semantic highlighting, all from the
same compiler front end the `viso` command builds apps with.

Most people never install it on its own: `viso lsp` (from
[`viso-cli`](https://crates.io/crates/viso-cli)) runs the same server, and the
Viso editor extensions start it for `.vs` files.

```bash
cargo install viso-lsp
viso-lsp            # speaks LSP over stdin and stdout
```

The crate is two layers:

- `engine`: the analysis as plain functions from source text and a position
  to spans and edits, with no protocol in them, so each is testable without an
  editor.
- the `viso-lsp` binary: a synchronous, `Content-Length`-framed JSON-RPC loop
  over stdio that hands each request to the engine.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
