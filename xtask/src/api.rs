//! `cargo xtask check-api`: the facade's public API held to a tracked snapshot.
//!
//! ```text
//! cargo xtask check-api [--bless]
//! ```
//!
//! For each crate the facade exposes, it lists every `pub` item: its signature
//! up to the body, prefixed by the `impl` or `trait` it is in. Lines are
//! whitespace-normalized and sorted, so moving code does not change the list,
//! but changing a signature, adding or removing an item does. The lists live in
//! `xtask/api/<crate>.txt`. A change fails until the snapshot is rewritten with
//! `--bless` (or `cargo xtask bless`) in the same commit, which puts every API
//! change in the diff a reviewer reads.
//!
//! Excluded: `#[cfg(test)]` items, `tests` modules and files, `#[doc(hidden)]`
//! items and everything under them, and `pub(crate)`/`pub(super)`/`pub(in …)`.
//! Items `pub` inside a private module are listed too; a re-export can make
//! them reachable, and a list that errs on the side of more is still a list
//! that catches every change.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The crates whose items the facade exposes, and their source roots.
const CRATES: &[(&str, &str)] = &[
    ("viso", "crates/viso/src"),
    ("viso-ui", "crates/ui/src"),
    ("viso-widgets", "crates/widgets/src"),
    ("viso-render", "crates/render/src"),
    ("viso-gpu", "crates/gpu/src"),
    ("viso-platform", "crates/platform/src"),
    ("viso-runtime", "crates/runtime/src"),
    ("viso-math", "crates/math/src"),
];

pub fn check_api(args: &[String]) -> ExitCode {
    let bless = match args {
        [] => false,
        [flag] if flag == "--bless" => true,
        _ => {
            eprintln!("usage: cargo xtask check-api [--bless]");
            return ExitCode::FAILURE;
        }
    };
    let root = crate::workspace_root();
    let dir = root.join("xtask/api");
    let mut stale = Vec::new();
    for (name, src) in CRATES {
        let text = snapshot(&root.join(src));
        let path = dir.join(format!("{name}.txt"));
        if bless {
            if let Err(e) =
                std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, &text))
            {
                eprintln!("check-api: writing {}: {e}", path.display());
                return ExitCode::FAILURE;
            }
            continue;
        }
        let found = std::fs::read_to_string(&path).unwrap_or_default();
        if found != text {
            report(name, &found, &text);
            stale.push(*name);
        }
    }
    if bless {
        println!("check-api: snapshots written under xtask/api/");
        return ExitCode::SUCCESS;
    }
    if stale.is_empty() {
        println!("check-api: the public API matches xtask/api/");
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "check-api: the public API of {} changed; review it and run \
             `cargo xtask check-api --bless`",
            stale.join(", ")
        );
        ExitCode::FAILURE
    }
}

/// Prints the lines added and removed, at most 40 of each.
fn report(name: &str, old: &str, new: &str) {
    let old: std::collections::BTreeSet<&str> = old.lines().collect();
    let new: std::collections::BTreeSet<&str> = new.lines().collect();
    eprintln!("{name}:");
    for line in new.difference(&old).take(40) {
        eprintln!("  + {line}");
    }
    for line in old.difference(&new).take(40) {
        eprintln!("  - {line}");
    }
}

/// The sorted item list of the crate at `src`.
pub fn snapshot(src: &Path) -> String {
    let mut files = Vec::new();
    collect(src, &mut files);
    files.sort();
    let hidden = hidden_files(&files);
    let mut items = Vec::new();
    for file in files {
        if hidden.iter().any(|h| file.starts_with(h)) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&file) {
            items.extend(scan(&text));
        }
    }
    items.sort();
    items.dedup();
    let mut out = items.join("\n");
    out.push('\n');
    out
}

/// The files and directories of modules declared `#[doc(hidden)]` or
/// `#[cfg(test)]` (`#[doc(hidden)] #[path = "x.rs"] pub mod y;`, `mod y;`).
fn hidden_files(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut hidden = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let dir = file.parent().unwrap_or(Path::new("."));
        // A non-`mod.rs`/`lib.rs` file's submodules live in a directory named
        // after it.
        let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let sub = if matches!(stem, "mod" | "lib" | "main") {
            dir.to_owned()
        } else {
            dir.join(stem)
        };
        let mut attrs: Vec<String> = Vec::new();
        for line in strip(&text).lines() {
            let line = line.trim();
            if line.starts_with("#[") {
                attrs.push(line.replace(' ', ""));
                continue;
            }
            if let Some(name) = line
                .strip_suffix(';')
                .and_then(|l| l.rsplit_once("mod "))
                .map(|(_, n)| n.trim())
                && attrs.iter().any(|a| hides(a))
            {
                let path = attrs.iter().find_map(|a| {
                    a.strip_prefix("#[path=")
                        .and_then(|p| p.strip_suffix(']'))
                        .map(|p| p.trim_matches('"').to_owned())
                });
                match path {
                    Some(p) => hidden.push(dir.join(p)),
                    None => {
                        hidden.push(sub.join(format!("{name}.rs")));
                        hidden.push(sub.join(name));
                    }
                }
            }
            if !line.is_empty() {
                attrs.clear();
            }
        }
    }
    hidden
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" {
                collect(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

/// Source with comments, string and char literals blanked, so braces and
/// keywords inside them do not count. Line structure is kept.
fn strip(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    if b[i] == b'\n' {
                        out.push('\n');
                    }
                    i += 1;
                }
            }
        } else if c == b'r'
            && (b.get(i + 1) == Some(&b'"') || b.get(i + 1) == Some(&b'#'))
            && !b
                .get(i.wrapping_sub(1))
                .is_some_and(|p| p.is_ascii_alphanumeric() || *p == b'_')
        {
            // Raw string: r"…", r#"…"#.
            let mut j = i + 1;
            let mut hashes = 0;
            while b.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if b.get(j) != Some(&b'"') {
                out.push(c as char);
                i += 1;
                continue;
            }
            j += 1;
            out.push_str("\"\"");
            'raw: while j < b.len() {
                if b[j] == b'"' && (0..hashes).all(|k| b.get(j + 1 + k) == Some(&b'#')) {
                    j += 1 + hashes;
                    break 'raw;
                }
                if b[j] == b'\n' {
                    out.push('\n');
                }
                j += 1;
            }
            i = j;
        } else if c == b'"' {
            // A short one-line string without brackets or semicolons is kept,
            // so `extern "C"` and a constant's text stay in the list.
            let start = i;
            i += 1;
            let mut lines = 0;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                if b.get(i) == Some(&b'\n') {
                    lines += 1;
                }
                i += 1;
            }
            i += 1;
            let literal = &text[start..i.min(text.len())];
            if lines == 0 && literal.len() <= 42 && !literal.contains(['{', '}', '[', ']', ';']) {
                out.push_str(literal);
            } else {
                out.push_str("\"\"");
                out.extend(std::iter::repeat_n('\n', lines));
            }
        } else if c == b'\'' {
            // A char literal ('x', '\n', '\u{..}') or a lifetime ('a).
            let close = if b.get(i + 1) == Some(&b'\\') {
                b[i + 2..]
                    .iter()
                    .position(|&x| x == b'\'')
                    .map(|p| i + 2 + p)
            } else if b.get(i + 2) == Some(&b'\'') {
                Some(i + 2)
            } else {
                None
            };
            match close {
                Some(end) if end - i <= 12 => {
                    out.push_str("' '");
                    i = end + 1;
                }
                _ => {
                    out.push('\'');
                    i += 1;
                }
            }
        } else {
            out.push(c as char);
            i += 1;
        }
    }
    out
}

/// The scopes the scanner tracks.
#[derive(Clone)]
enum Scope {
    /// A module or the file: items in it are listed bare.
    Module,
    /// An `impl` or `trait` block: its methods are listed under its header.
    Block(String),
    /// A public struct's fields or a public enum's variants, listed under
    /// its header; `enum` lists every variant, a struct its `pub` fields.
    Fields { header: String, all: bool },
    /// Anything else (a function body, a hidden or test item): nothing in it
    /// is listed.
    Opaque,
}

fn scan(text: &str) -> Vec<String> {
    let text = strip(text);
    let mut items = Vec::new();
    let mut stack: Vec<Scope> = vec![Scope::Module];
    // The statement being read: from the last `;`, `{` or `}`.
    let mut pending = String::new();
    // Bracket depth inside a field list, so `HashMap<K, V>` is one field.
    let mut nest = 0i32;
    // Square-bracket depth, so the `;` of an array type `[T; N]` does not
    // end the statement.
    let mut square = 0u32;
    let mut prev = ' ';
    for ch in text.chars() {
        match ch {
            '[' => square += 1,
            ']' => square = square.saturating_sub(1),
            ';' if square > 0 => {
                pending.push(ch);
                prev = ch;
                continue;
            }
            _ => {}
        }
        let in_fields = matches!(stack.last(), Some(Scope::Fields { .. }));
        if in_fields {
            match ch {
                '<' | '(' | '[' => nest += 1,
                '>' if prev != '-' => nest -= 1,
                ')' | ']' => nest -= 1,
                ',' if nest <= 0 => {
                    flush_field(&mut items, stack.last(), &pending);
                    pending.clear();
                    prev = ch;
                    continue;
                }
                _ => {}
            }
        }
        prev = ch;
        match ch {
            '{' if in_fields => {
                // A struct-like variant: listed by its name, its fields not.
                flush_field(&mut items, stack.last(), &pending);
                pending.clear();
                stack.push(Scope::Opaque);
            }
            '}' if in_fields => {
                flush_field(&mut items, stack.last(), &pending);
                pending.clear();
                nest = 0;
                stack.pop();
            }
            '{' => {
                let head = normalize(&pending);
                pending.clear();
                let (attrs, head) = split_attrs(&head);
                let hidden = attrs.iter().any(|a| hides(a));
                let parent = stack.last().cloned().unwrap_or(Scope::Opaque);
                let scope = match parent {
                    Scope::Opaque => Scope::Opaque,
                    _ if hidden => Scope::Opaque,
                    Scope::Module | Scope::Block(_) => {
                        let item = item_kind(&head);
                        if let Some(sig) = public(&head, &parent) {
                            items.push(prefixed(&parent, &sig));
                        }
                        match item {
                            Kind::Mod => {
                                if head.ends_with("mod tests") || head.contains(" mod tests") {
                                    Scope::Opaque
                                } else {
                                    Scope::Module
                                }
                            }
                            Kind::Impl | Kind::Trait => {
                                let public_trait = matches!(item, Kind::Impl)
                                    || head.starts_with("pub trait")
                                    || head.contains(" pub trait")
                                    || head.starts_with("pub unsafe trait");
                                if public_trait {
                                    Scope::Block(strip_where(&head))
                                } else {
                                    Scope::Opaque
                                }
                            }
                            Kind::Struct | Kind::Enum if head.starts_with("pub ") => {
                                Scope::Fields {
                                    header: strip_where(&head),
                                    all: matches!(item, Kind::Enum),
                                }
                            }
                            _ => Scope::Opaque,
                        }
                    }
                    Scope::Fields { .. } => Scope::Opaque,
                };
                stack.push(scope);
            }
            '}' => {
                pending.clear();
                if stack.len() > 1 {
                    stack.pop();
                }
            }
            ';' => {
                let head = normalize(&pending);
                pending.clear();
                let (attrs, head) = split_attrs(&head);
                if attrs.iter().any(|a| hides(a)) {
                    continue;
                }
                let parent = stack.last().cloned().unwrap_or(Scope::Opaque);
                if matches!(parent, Scope::Opaque) {
                    continue;
                }
                if let Some(sig) = public(&head, &parent) {
                    items.push(prefixed(&parent, &sig));
                }
            }
            _ => pending.push(ch),
        }
    }
    items
}

enum Kind {
    Mod,
    Impl,
    Trait,
    Struct,
    Enum,
    Other,
}

/// Lists the field or variant `pending` under its struct or enum.
fn flush_field(items: &mut Vec<String>, scope: Option<&Scope>, pending: &str) {
    let Some(Scope::Fields { header, all }) = scope else {
        return;
    };
    let (attrs, field) = split_attrs(&normalize(pending));
    if field.is_empty() || attrs.iter().any(|a| hides(a)) {
        return;
    }
    if *all || field.starts_with("pub ") {
        let field = field.split(" = ").next().unwrap_or(&field);
        items.push(format!("{header} :: {field}"));
    }
}

fn item_kind(head: &str) -> Kind {
    let words: Vec<&str> = head.split(' ').collect();
    let first = words
        .iter()
        .find(|w| !matches!(**w, "pub" | "unsafe" | "default") && !w.starts_with("pub("));
    match first.copied() {
        Some("mod") => Kind::Mod,
        Some(w) if w == "impl" || w.starts_with("impl<") => Kind::Impl,
        Some("trait") | Some("auto") => Kind::Trait,
        Some("struct") | Some("union") => Kind::Struct,
        Some("enum") => Kind::Enum,
        _ => Kind::Other,
    }
}

/// The signature of `head` if it declares a public item in `scope`.
fn public(head: &str, scope: &Scope) -> Option<String> {
    if head.is_empty() {
        return None;
    }
    match scope {
        // A trait's items are public with the trait; an impl of a trait has
        // no `pub` of its own, and its methods are the trait's.
        Scope::Block(block) if is_trait_block(block) => {
            let first = head.split(' ').next()?;
            if matches!(first, "fn" | "type" | "const" | "unsafe" | "async") {
                Some(head.to_owned())
            } else {
                None
            }
        }
        Scope::Block(block) if is_trait_impl(block) => None,
        _ => {
            let rest = head.strip_prefix("pub ")?;
            // A struct's fields are separated by `,`; the scanner splits on
            // `{`/`;`, so `pub struct S { pub a: u8, pub b: u8 }` lists the
            // struct alone. Field changes surface through tuple structs and
            // the struct header only; this is a list of items.
            Some(format!("pub {}", rest))
        }
    }
}

fn is_trait_block(header: &str) -> bool {
    header.starts_with("pub trait")
        || header.starts_with("pub unsafe trait")
        || header.contains(" trait ") && !header.starts_with("impl")
}

fn is_trait_impl(header: &str) -> bool {
    (header.starts_with("impl") || header.starts_with("unsafe impl")) && header.contains(" for ")
}

fn prefixed(scope: &Scope, sig: &str) -> String {
    let sig = strip_where(sig);
    match scope {
        Scope::Block(header) => format!("{header} :: {sig}"),
        _ => sig,
    }
}

/// A header without its `where` clause, which is noise for a list.
fn strip_where(head: &str) -> String {
    match head.find(" where ") {
        Some(at) => head[..at].to_owned(),
        None => head.to_owned(),
    }
}

/// Leading attributes split from the item.
fn split_attrs(head: &str) -> (Vec<String>, String) {
    let mut attrs = Vec::new();
    let mut rest = head.trim_start();
    while rest.starts_with("#[") || rest.starts_with("#![") {
        let mut depth = 0;
        let mut end = None;
        for (i, ch) in rest.char_indices() {
            match ch {
                '[' => depth += 1,
                ']' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { break };
        attrs.push(rest[..=end].to_owned());
        rest = rest[end + 1..].trim_start();
    }
    (attrs, rest.to_owned())
}

fn hides(attr: &str) -> bool {
    let a = attr.replace(' ', "");
    a.starts_with("#[doc(hidden)")
        || a == "#[cfg(test)]"
        || a.starts_with("#[cfg(all(test")
        || a.starts_with("#[test]")
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_public_items_under_their_blocks() {
        let src = r#"
            //! doc { not a brace
            pub struct A { pub x: u8, y: HashMap<K, V>, pub z: Vec<(u8, u8)>, pub c: [u8; 4] }
            pub enum E { One, Two { a: u8 }, Three(u8) = 3 }
            struct Private;
            pub(crate) fn hidden_crate() {}
            #[doc(hidden)]
            pub fn hidden() { pub fn inner() {} }
            impl A {
                pub fn new(s: &str) -> A { let _ = "}"; A { x: 0 } }
                fn private(&self) {}
            }
            impl Clone for A { fn clone(&self) -> A { todo!() } }
            pub trait T { fn t(&self) -> u8; fn a(&self, p: [f32; 2]) -> [u8; 4]; type Out; }
            pub mod m { pub const C: u8 = b'{'; pub const S: &str = "[["; }
            #[cfg(test)]
            mod tests { pub fn t() {} }
            pub use crate::m::C;
        "#;
        let items = scan(src);
        assert_eq!(
            items,
            [
                "pub struct A",
                "pub struct A :: pub x: u8",
                "pub struct A :: pub z: Vec<(u8, u8)>",
                "pub struct A :: pub c: [u8; 4]",
                "pub enum E",
                "pub enum E :: One",
                "pub enum E :: Two",
                "pub enum E :: Three(u8)",
                "impl A :: pub fn new(s: &str) -> A",
                "pub trait T",
                "pub trait T :: fn t(&self) -> u8",
                "pub trait T :: fn a(&self, p: [f32; 2]) -> [u8; 4]",
                "pub trait T :: type Out",
                "pub mod m",
                "pub const C: u8 = b' '",
                "pub const S: &str = \"\"",
                "pub use crate::m::C",
            ]
        );
    }
}
