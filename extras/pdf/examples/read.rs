//! Read a PDF and report what each page draws and reads:
//! `cargo run -p viso-pdf --example read -- file.pdf [page]`.

use std::time::Instant;

use viso_pdf::read::{Document, Mark};

fn main() {
    let mut args = std::env::args().skip(1);
    let path = args.next().expect("a PDF file");
    let only: Option<usize> = args.next().map(|p| p.parse().expect("a page number"));
    let bytes = std::fs::read(&path).expect("readable");
    let start = Instant::now();
    let doc = match Document::parse(bytes) {
        Ok(doc) => doc,
        Err(e) => {
            println!("{path}: {e:?}");
            return;
        }
    };
    println!(
        "{path}: {} pages, title {:?}, opened in {:?}",
        doc.page_count(),
        doc.title(),
        start.elapsed()
    );
    let pages: Vec<usize> = match only {
        Some(p) => vec![p],
        None => (0..doc.page_count()).collect(),
    };
    for i in pages {
        let start = Instant::now();
        let Some(page) = doc.page(i) else {
            println!("page {i}: unreadable");
            continue;
        };
        let (mut fills, mut strokes, mut images, mut clipped) = (0, 0, 0, 0);
        for mark in &page.marks {
            let clip = match mark {
                Mark::Fill { clip, .. } => {
                    fills += 1;
                    clip
                }
                Mark::Stroke { clip, .. } => {
                    strokes += 1;
                    clip
                }
                Mark::Image { clip, .. } => {
                    images += 1;
                    clip
                }
            };
            clipped += usize::from(clip.is_some());
        }
        println!(
            "page {i}: {:?} pt, {fills} fills, {strokes} strokes, {images} images ({clipped} clipped), {} chars in {} lines, {:?}",
            page.size,
            page.text.chars.len(),
            page.text.lines.len(),
            start.elapsed()
        );
        if only.is_some() {
            println!("{}", page.text.text);
        }
    }
}
