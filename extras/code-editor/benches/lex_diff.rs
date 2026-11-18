//! Lexing a large file, re-lexing after a keystroke, and diffing two large
//! files. `cargo bench -p viso-code-editor --bench lex_diff`.

use std::hint::black_box;
use std::rc::Rc;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use viso_code_editor::diff::Diff;
use viso_code_editor::highlight::Language;
use viso_code_editor::lang::Lang;
use viso_code_editor::{Change, ChangeSet, EditKind, Session};

const LINES: usize = 100_000;

/// `n` lines of a sample, over and over.
fn large(sample: &str, n: usize) -> String {
    let lines: Vec<&str> = sample.lines().collect();
    let mut out = String::with_capacity(n * 40);
    for i in 0..n {
        out.push_str(lines[i % lines.len()]);
        out.push('\n');
    }
    out
}

/// Lexes every line of `text` from the top.
fn lex_all(
    lang: &dyn Language,
    text: &str,
    out: &mut Vec<viso_code_editor::highlight::Token>,
) -> u32 {
    let mut state = 0;
    for line in text.split('\n') {
        out.clear();
        state = lang.line(state, line, out);
    }
    state
}

fn lexing(c: &mut Criterion) {
    let samples = [
        (
            "rust",
            include_str!("../tests/lex/samples/rust.rs"),
            Lang::Rust,
        ),
        (
            "typescript",
            include_str!("../tests/lex/samples/typescript.ts"),
            Lang::TypeScript,
        ),
        (
            "python",
            include_str!("../tests/lex/samples/python.py"),
            Lang::Python,
        ),
        (
            "markdown",
            include_str!("../tests/lex/samples/markdown.md"),
            Lang::Markdown,
        ),
        (
            "html",
            include_str!("../tests/lex/samples/html.html"),
            Lang::Html,
        ),
    ];
    let mut g = c.benchmark_group("lex 100k lines");
    for (name, sample, lang) in samples {
        let text = large(sample, LINES);
        g.throughput(Throughput::Bytes(text.len() as u64));
        let mut out = Vec::with_capacity(256);
        g.bench_function(name, |b| {
            b.iter(|| black_box(lex_all(&lang, black_box(&text), &mut out)))
        });
    }
    g.finish();

    // A keystroke near the top of a large file, and the screen's lines
    // after it: what re-lexing costs once every state is known.
    let text = large(include_str!("../tests/lex/samples/rust.rs"), LINES);
    let mut session = Session::new(&text);
    session.set_language(Rc::new(Lang::Rust));
    let mut tokens = Vec::new();
    session.tokens(LINES - 1, &mut tokens);
    c.bench_function("relex after a keystroke, 100k lines of Rust", |b| {
        b.iter(|| {
            let at = session.doc().line_start(10) + 4;
            session.apply(
                EditKind::Other,
                ChangeSet::one(Change::insert(at, "x")),
                None,
                true,
            );
            for l in 0..60 {
                session.tokens(l, &mut tokens);
            }
            session.tokens(LINES - 1, &mut tokens);
            session.undo();
        })
    });
}

/// `text` with a line changed, added or removed every `every` lines.
fn edited(text: &str, every: usize) -> String {
    let mut out = String::with_capacity(text.len() + 1024);
    for (i, line) in text.lines().enumerate() {
        match i % every {
            0 => {
                out.push_str(line);
                out.push_str(" // changed\n");
            }
            3 => {}
            7 => {
                out.push_str("    let added = 1;\n");
                out.push_str(line);
                out.push('\n');
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

fn diffing(c: &mut Criterion) {
    let old = large(include_str!("../tests/lex/samples/rust.rs"), LINES);
    let mut g = c.benchmark_group("diff 100k lines");
    for every in [1000, 50] {
        let new = edited(&old, every);
        g.throughput(Throughput::Bytes((old.len() + new.len()) as u64));
        g.bench_function(format!("a change every {every} lines"), |b| {
            b.iter(|| black_box(Diff::new(black_box(&old), black_box(&new))))
        });
    }
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().sample_size(20);
    targets = lexing, diffing
}
criterion_main!(benches);
