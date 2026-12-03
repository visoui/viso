# viso-lexer

A lossless tokenizer for Viso's `.vs` source. It turns source text into a
flat stream of tokens, whitespace and comments included, so the tokens
cover every byte. A malformed span becomes a token carrying a `LexError`
rather than stopping the stream.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which brings in what they
need. The `.vs` compiler parses from this stream, and the Viso code editor
highlights with it; depend on this crate directly only to
highlight or scan `.vs` source yourself.

```rust
use viso_lexer::tokenize;

let source = "component Counter { state count = 0; }";
for token in tokenize(source) {
    if !token.kind.is_trivia() {
        println!("{:?} {:?}", token.kind, token.text(source));
    }
}
```

A `Token` is a `SyntaxKind`, a byte `TextRange` and an optional error; it
holds no text, which `Token::text` slices from the source. `tokenize` ends
the stream with `SyntaxKind::Eof`. `Lexer` yields one token at a time, and
`Lexer::resume` restarts it at an offset with a saved `LexState`, for
re-lexing after an edit. `LineIndex` turns a byte offset into a line and
column.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
