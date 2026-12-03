# viso-terminal

A terminal emulator widget for Viso apps: an escape-sequence parser for a
VT100/xterm subset, the screen of cells it drives, and a view that draws that
screen and sends back what the user types. It is an optional extra for
[Viso](https://viso.im), used alongside the
[`viso`](https://crates.io/crates/viso) crate.

```rust
use viso_terminal::{TerminalHandle, terminal};

let term: TerminalHandle = cx.handle();
terminal()
    .on_input(move |w, bytes| {
        // Write `bytes` to the program. Here, echo them back.
        term.feed(w, bytes);
    })
    .on_resize(|_, cols, rows| { /* tell the program its new size */ })
    .on_title(|_, title| { /* a title the program set */ })
    .handle(term)
    .build(cx);
```

The crate starts no programs and opens no pseudo-terminal: the app connects
the view to whatever writes the output, and `feed` hands it the bytes. By
default the view is 80 by 24, fills its parent with its grid following its
box, and keeps 10 000 lines of scrollback.

The view draws each visible row as a text node of colored spans, and every
background, the cursor, and the underlines and strikes as one batch of quads
under them. Only rows whose content changed are shaped again.

- `TerminalHandle`: `feed`, `send`, `resize`, `scroll_to_bottom`,
  `scroll_lines`, `clear_scrollback`, `title`, `grid_size` and `with_screen`.
- `TerminalView` options: `grid`, `fit`, `scrollback`, `palette`
  (`Palette::dark`, `Palette::light`), `font_size`, `line_height`, `family`,
  `padding`, `label`, `live` and `alt_sends_escape`.
- The model needs no UI. `Parser` reads the byte stream in pieces of any size
  and hands it to a `Handler`. `Screen` is that handler: a grid of `Cell`s
  with a cursor, a scroll region, the primary and alternate screens, and
  scrollback. `Terminal` pairs the two, and `encode_key` turns a key into the
  bytes a terminal sends.
- Supported: the C0 controls; cursor movement, erasing, editing, scrolling
  regions and tab stops; SGR attributes with the 16, 256 and 24-bit colors;
  DEC line drawing; the alternate screen, bracketed paste and focus reports;
  cursor shapes; status and device-attribute replies; and OSC 0 and 2
  titles. Anything else is read and ignored.

```rust
use viso_terminal::Terminal;

let mut term = Terminal::new(20, 3, 100);
term.feed(b"\x1b[1;32mok\x1b[0m done\r\n");
assert_eq!(term.screen().row_text(0), "ok done");
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
