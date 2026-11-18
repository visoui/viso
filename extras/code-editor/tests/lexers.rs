//! The lexers: a golden dump of each language's sample, re-lexing after
//! random edits agreeing with lexing from scratch, and every state a line
//! can start in lexed safely. `BLESS=1` writes the goldens again.

use std::fmt::Write as _;
use std::path::Path;

use viso_code_editor::highlight::{Language, Token, TokenKind};
use viso_code_editor::lang::Lang;
use viso_code_editor::{Change, ChangeSet, EditKind, Session};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/lex");

/// Every sample, and its language.
fn samples() -> Vec<(String, String, Lang)> {
    let mut out = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(Path::new(DIR).join("samples"))
        .expect("samples")
        .map(|e| e.expect("entry").file_name().into_string().expect("name"))
        .collect();
    names.sort();
    for name in names {
        let text =
            std::fs::read_to_string(Path::new(DIR).join("samples").join(&name)).expect("read");
        let lang = Lang::detect(&name, &text).unwrap_or_else(|| panic!("{name}: no language"));
        out.push((name, text, lang));
    }
    out
}

/// Each line's tokens, lexed from the top.
fn lex_all(lang: &dyn Language, text: &str) -> Vec<Vec<Token>> {
    let mut state = 0;
    text.split('\n')
        .map(|line| {
            let mut out = Vec::new();
            state = lang.line(state, line, &mut out);
            out
        })
        .collect()
}

/// The tokens of each line, one line of the dump a source line: what is
/// not space, with its kind.
fn dump(lang: &dyn Language, text: &str) -> String {
    let mut s = String::new();
    for (n, (line, tokens)) in text.split('\n').zip(lex_all(lang, text)).enumerate() {
        let _ = writeln!(s, "{:>3} {line}", n + 1);
        let mut at = 0;
        let mut parts = Vec::new();
        for t in &tokens {
            let end = (at + t.len as usize).min(line.len());
            let piece = &line[at..end];
            at = end;
            if t.kind == TokenKind::Text && piece.trim().is_empty() {
                continue;
            }
            parts.push(format!("{:?}`{}`", t.kind, piece.trim()));
        }
        if !parts.is_empty() {
            let _ = writeln!(s, "    {}", parts.join(" "));
        }
    }
    s
}

#[test]
fn each_sample_lexes_as_its_golden_says() {
    let bless = std::env::var_os("BLESS").is_some();
    let mut failed = Vec::new();
    for (name, text, lang) in samples() {
        let got = dump(&lang, &text);
        let path = Path::new(DIR).join("golden").join(format!("{name}.txt"));
        if bless {
            std::fs::create_dir_all(path.parent().expect("dir")).expect("mkdir");
            std::fs::write(&path, &got).expect("write");
            continue;
        }
        let want = std::fs::read_to_string(&path).unwrap_or_default();
        if want != got {
            failed.push(name);
        }
    }
    assert!(
        failed.is_empty(),
        "goldens differ (BLESS=1 to write): {failed:?}"
    );
}

/// The kind of the token holding the first `needle` on `line` of `text`.
fn kind_of(lang: Lang, text: &str, line: usize, needle: &str) -> TokenKind {
    let tokens = &lex_all(&lang, text)[line];
    let l = text.split('\n').nth(line).expect("line");
    let at = l
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on {l:?}"));
    viso_code_editor::highlight::kind_at(tokens, at)
}

#[test]
fn names_and_literals_are_what_a_reader_sees() {
    use TokenKind as K;
    let rust = "fn main() { let x: u32 = foo::bar(1); 'a: loop {} x.len(); vec![]; }";
    for (needle, kind) in [
        ("fn", K::Keyword),
        ("main", K::Function),
        ("u32", K::Type),
        ("foo", K::Namespace),
        ("bar", K::Function),
        ("1", K::Number),
        ("'a", K::Label),
        ("len", K::Function),
        ("vec", K::Macro),
    ] {
        assert_eq!(kind_of(Lang::Rust, rust, 0, needle), kind, "{needle}");
    }
    let js = "const re = /a+b/g; const d = a / b / c; const t = `x ${y} z`;";
    assert_eq!(kind_of(Lang::JavaScript, js, 0, "/a+b/"), K::String);
    assert_eq!(kind_of(Lang::JavaScript, js, 0, "/ b"), K::Operator);
    assert_eq!(kind_of(Lang::JavaScript, js, 0, "y}"), K::Variable);
    assert_eq!(kind_of(Lang::JavaScript, js, 0, " z"), K::String);
    let py = "def f(x):\n    return f\"{x!r} {{no}}\"  # done";
    assert_eq!(kind_of(Lang::Python, py, 0, "f("), K::Function);
    assert_eq!(kind_of(Lang::Python, py, 1, "x!r"), K::Variable);
    assert_eq!(kind_of(Lang::Python, py, 1, "{{"), K::Escape);
    assert_eq!(kind_of(Lang::Python, py, 1, "# done"), K::Comment);
    let json = "{\"key\": \"value\", \"n\": 1}";
    assert_eq!(kind_of(Lang::Json, json, 0, "\"key\""), K::Property);
    assert_eq!(kind_of(Lang::Json, json, 0, "\"value\""), K::String);
    let sql = "SELECT name FROM t WHERE x = 'it''s'";
    assert_eq!(kind_of(Lang::Sql, sql, 0, "SELECT"), K::Keyword);
    assert_eq!(kind_of(Lang::Sql, sql, 0, "''"), K::Escape);
    let md = "# Title\n\nSome **bold** and `code`.\n```rust\nfn x() {}\n```";
    assert_eq!(kind_of(Lang::Markdown, md, 0, "Title"), K::Heading);
    assert_eq!(kind_of(Lang::Markdown, md, 2, "bold"), K::Strong);
    assert_eq!(kind_of(Lang::Markdown, md, 2, "code"), K::String);
    assert_eq!(kind_of(Lang::Markdown, md, 4, "fn"), K::Keyword);
    let html = "<p class=\"a\">x &amp; y</p><script>let a = 1;</script>";
    assert_eq!(kind_of(Lang::Html, html, 0, "p "), K::Tag);
    assert_eq!(kind_of(Lang::Html, html, 0, "class"), K::Property);
    assert_eq!(kind_of(Lang::Html, html, 0, "&amp;"), K::Escape);
    assert_eq!(kind_of(Lang::Html, html, 0, "let"), K::Keyword);
    let css = "a:hover { color: #fff; margin: 0 2px; }";
    assert_eq!(kind_of(Lang::Css, css, 0, "a:"), K::Tag);
    assert_eq!(kind_of(Lang::Css, css, 0, "color"), K::Property);
    assert_eq!(kind_of(Lang::Css, css, 0, "#fff"), K::Constant);
    assert_eq!(kind_of(Lang::Css, css, 0, "2px"), K::Number);
    let yaml = "key: value\nlist:\n  - 3\nblock: |\n  text: here\nnext: true";
    assert_eq!(kind_of(Lang::Yaml, yaml, 0, "key"), K::Property);
    assert_eq!(kind_of(Lang::Yaml, yaml, 0, "value"), K::String);
    assert_eq!(kind_of(Lang::Yaml, yaml, 2, "3"), K::Number);
    assert_eq!(kind_of(Lang::Yaml, yaml, 4, "text"), K::String);
    assert_eq!(kind_of(Lang::Yaml, yaml, 5, "next"), K::Property);
    assert_eq!(kind_of(Lang::Yaml, yaml, 5, "true"), K::Builtin);
    let sh = "for f in *.txt; do echo \"$f\" --x; done";
    assert_eq!(kind_of(Lang::Shell, sh, 0, "for"), K::Keyword);
    assert_eq!(kind_of(Lang::Shell, sh, 0, "echo"), K::Function);
    assert_eq!(kind_of(Lang::Shell, sh, 0, "$f"), K::Variable);
    assert_eq!(kind_of(Lang::Shell, sh, 0, "--x"), K::Parameter);
}

#[test]
fn a_file_is_known_by_its_name_or_its_first_line() {
    assert_eq!(Lang::from_path("src/main.rs"), Some(Lang::Rust));
    assert_eq!(Lang::from_path("C:\\x\\App.TSX"), Some(Lang::Tsx));
    assert_eq!(Lang::from_path("Cargo.lock"), Some(Lang::Toml));
    assert_eq!(Lang::from_path("Makefile"), Some(Lang::Shell));
    assert_eq!(Lang::from_path("shader.frag"), Some(Lang::Glsl));
    assert_eq!(Lang::from_path("README"), None);
    assert_eq!(
        Lang::from_first_line("#!/usr/bin/env python3"),
        Some(Lang::Python)
    );
    assert_eq!(Lang::from_first_line("#!/bin/bash -e"), Some(Lang::Shell));
    assert_eq!(
        Lang::from_first_line("#!/usr/bin/env -S node --flag"),
        Some(Lang::JavaScript)
    );
    assert_eq!(
        Lang::from_first_line("<?xml version=\"1.0\"?>"),
        Some(Lang::Xml)
    );
    assert_eq!(Lang::from_first_line("<!DOCTYPE html>"), Some(Lang::Html));
    assert_eq!(Lang::detect("script", "#!/bin/sh\necho"), Some(Lang::Shell));
    assert_eq!(Lang::from_name("C++"), Some(Lang::Cpp));
    assert_eq!(Lang::from_name("Py"), Some(Lang::Python));
    for l in Lang::ALL {
        assert_eq!(Lang::from_index(l.index()), Some(l));
        assert_eq!(Lang::from_name(l.display_name()), Some(l));
    }
}

/// A small deterministic random source.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// What the random edits put in: what opens and closes what runs over
/// lines in one language or another.
const PIECES: &[&str] = &[
    "\"",
    "'",
    "`",
    "/*",
    "*/",
    "\n",
    "#",
    "<!--",
    "-->",
    "\"\"\"",
    "'''",
    "${",
    "}",
    "{",
    "r#\"",
    "\"#",
    "x",
    " ",
    "//",
    "<script>",
    "</script>",
    "<style>",
    "```",
    "```rust\n",
    "|\n  ",
    "<<EOF\n",
    "\nEOF\n",
    "--[[",
    "]]",
    "\\",
    "<a href=\"",
    ">",
    "é",
    "日本",
    "---\n",
    "  - ",
    ": ",
    "@",
    "R\"x(",
    ")x\"",
];

/// The char boundary at or before `at`.
fn floor(text: &str, mut at: usize) -> usize {
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[test]
fn relexing_after_edits_agrees_with_lexing_from_scratch() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    for (name, text, lang) in samples() {
        let mut session = Session::new(&text);
        session.set_language(std::rc::Rc::new(lang));
        let mut tokens = Vec::new();
        for step in 0..200 {
            let len = session.doc().len();
            let at = floor(&session.text(), rng.below(len + 1));
            let change = if rng.below(3) == 0 && len > 0 {
                let text = session.text();
                let end = floor(&text, (at + 1 + rng.below(12)).min(len));
                Change::delete(at..end.max(at))
            } else {
                Change::insert(at, PIECES[rng.below(PIECES.len())])
            };
            session.apply(EditKind::Other, ChangeSet::one(change), None, true);
            // A few lines asked for, as a view draws: the states lexed so far
            // stay partly known.
            let lines = session.doc().line_count();
            for _ in 0..3 {
                session.tokens(rng.below(lines), &mut tokens);
            }
            if step % 10 == 9 {
                let fresh = lex_all(&lang, &session.text());
                for (l, want) in fresh.iter().enumerate().take(lines) {
                    session.tokens(l, &mut tokens);
                    assert_eq!(&tokens, want, "{name}: step {step}, line {l}");
                }
            }
        }
    }
}

#[test]
fn any_state_on_any_line_is_lexed_safely() {
    let mut rng = Rng(42);
    let mut lines: Vec<String> = samples()
        .iter()
        .flat_map(|(_, t, _)| t.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect();
    // Lines of random pieces too.
    for _ in 0..200 {
        let n = rng.below(8);
        lines.push(
            (0..n)
                .map(|_| PIECES[rng.below(PIECES.len())])
                .collect::<String>()
                .replace('\n', ""),
        );
    }
    let mut out = Vec::new();
    for lang in Lang::ALL {
        for line in &lines {
            for _ in 0..4 {
                let state = rng.next() as u32;
                out.clear();
                lang.line(state, line, &mut out);
                let mut at = 0usize;
                for t in &out {
                    at += t.len as usize;
                    assert!(at <= line.len(), "{lang:?} past the line: {line:?}");
                    assert!(
                        line.is_char_boundary(at),
                        "{lang:?} splits a char: {line:?}"
                    );
                }
            }
        }
    }
}
