# viso-code-editor

A code editor widget for Viso apps. `code_editor` builds an editor over a
text: a rope document edited with many cursors and an undo history,
highlighted by language, and drawn a visible line at a time with line
numbers, folding, wrapping, inlays and decorations. It has find and replace,
a diff view, and a hook for a language service. It is an optional extra for
[Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate.

```rust
use viso_code_editor::{EditorSlot, code_editor, lang};

let slot = EditorSlot::default();
let language = lang::detect("main.rs", &text);
code_editor(text)
    .language(language)
    .label("main.rs")
    .size(Sizing::fill())
    .on_change(|_ev, session| {
        // `session.text()` is the text as it now reads.
    })
    .handle(&slot)
    .build(cx);

// Later, from a handler: the text to save, line endings as the file had them.
if let Some(editor) = slot.borrow().as_ref() {
    let saved = editor.text();
}
```

Only the lines on screen have nodes, so a long file scrolls and edits like a
short one. Text sits on a grid of monospace cells, and wide characters take
the columns East Asian Width gives them.

- Languages: `lang::detect` tells a file's language by its name or its first
  line, and `lang::for_path` by its name alone. Lexers are built in for Rust,
  C, C++, C#, Java, Kotlin, Swift, Go, Dart, Zig, JavaScript, JSX,
  TypeScript, TSX, Python, Ruby, Lua, SQL, JSON, TOML, INI, YAML, Markdown,
  HTML, XML, CSS, SCSS, shell, GLSL, HLSL, WGSL, Metal, Protobuf and diffs.
  With the default `vs` feature, Viso's own `.vs` files are highlighted by
  the compiler's tokenizer.
- Editing: many cursors, an undo history, auto-pairs and auto-indent, and
  find and replace with literal or regular-expression queries. `Config` sets
  the tab size, spaces or tabs, wrapping and read-only, and `Theme::dark` and
  `Theme::light` set the colors.
- `diff_view(old, new)` shows two texts side by side or inline
  (`DiffLayout`), with the words that changed in a changed line.
- `EditorHandle` reads and edits the `Session` behind a built editor (`with`,
  `edit`, `text`) and runs editor commands (`run`).
- `LanguageService` is the hook for diagnostics, completions, hovers,
  go-to-definition and inlay hints. The `lsp` feature adds `lsp::LspClient`,
  a Language Server Protocol client over a server process's stdio, on desktop
  systems.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
