# viso-pdf

PDF documents of Viso views. `export` lays a view out on pages through the
core's paged capture (`viso::paged`) and writes PDF 1.7: boxes, paths,
gradients, meshes, clips and blended groups as vectors, text as Type 3
outline fonts a reader selects, searches and copies, and images, shadows,
shader brushes and 3D scenes as rasters at the document's resolution.

```rust
use viso_pdf::{Margins, PageSize, Pdf};

let reply = viso_pdf::export(
    Pdf::new(|cx| {
        // Build the document's view, as any other.
    })
    .size(PageSize::A4)
    .margins(Margins::all(48.0))
    .title("Invoice 42")
    .footer(|cx, page| {
        // "Page {page.number} of {page.count}".
    }),
);
```

`export` hands back a `Reply` at once; it answers with the file's bytes a
frame or a few later, once the view's text and images are ready. Write them
to a file, share them, or print them with `viso-print`.

`page_break` forces a break before what follows it, and `keep_together`
keeps a box on one page where it fits on one. The writer itself, `Document`,
takes any pages of primitives and glyph runs, with their glyphs and rasters
from a `PageSource`.

A `Document` may be tagged: `tag` adds the elements of its logical
structure (headings, paragraphs, lists, tables, figures with their
descriptions), `page_tagged` puts stretches of a page's draws under them as
marked content, and the file carries the structure tree, its parent tree
and `/MarkInfo`, with what no element holds marked as an artifact.
`outline` gives it bookmarks, each going to a page and a place on it.

## Reading and viewing

`read` opens PDF files — cross-reference streams, object streams, broken
files recovered by a scan, RC4 and AES encryption — and reads each page into
what it draws: paths, the outlines of its embedded TrueType, CFF, Type 1 and
Type 3 glyphs (non-embedded fonts drawn in stand-in faces), images, and the
text a reader selects and copies.

```rust
let doc = viso_pdf::read::Document::parse(std::fs::read("report.pdf")?)?;
let page = doc.page(0).unwrap();
println!("{} marks; it reads: {}", page.marks.len(), page.text.text);
```

A tagged file reads back its structure tree (`structure`, the role map
followed), the text of each marked-content sequence (`marked_text`), and
its text in logical order (`text_blocks`, `text`), actual text and
figures' descriptions in place of what they draw; an untagged one reads in
each page's content order. `outline` reads its bookmarks, explicit and named
destinations resolved to a page and a place.

`pdf_view` shows a read document: its pages in a virtual column, so a
thousand-page file reads and builds only the pages near the view. Pages are
vectors in their own points and stay sharp at any zoom (fit width, a scale,
pinch, Control-wheel, the primary modifier with `=`, `-`, `0`). A drag
selects text across pages, a double click a word, a triple click a line;
the primary modifier with A selects all and with C copies.

```rust
let handle: PdfHandle = cx.handle();
pdf_view(Arc::new(doc))
    .zoom(PdfZoom::FitWidth)
    .on_selection(move |cx, _| println!("{:?}", handle.selected_text(cx)))
    .handle(handle);
```

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
