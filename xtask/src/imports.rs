//! The module-level import rules `check-deps` holds below the crate edges:
//! which modules of the platform, UI, text, render, GPU and DSL crates may
//! name what.
//!
//! Each source file is parsed and every path it names, in a `use` or inline,
//! is resolved against its module (`crate::`, `self::`, `super::`), test
//! code (`#[cfg(test)]` and `#[test]` items) aside. A path is forbidden in a
//! module when a [`RULES`] entry for the module names a prefix of it, or
//! when it names a crate its crate must never depend on (the `NEVER`
//! table), which a stray `extern crate` or a path through a re-export would
//! otherwise reach.
//!
//! Every core crate (under `crates/` and `tools/`) is scanned once more for
//! the game ([`game_names`]): no production path names its crates, and no
//! string, macro bodies' included, names its `.vs` library.

use std::path::{Path, PathBuf};

use syn::visit::Visit;

/// One rule: in the modules of the crate at `dir` whose paths start with one
/// of `modules` (`""` is every module), no path may start with one of
/// `forbidden`.
pub(crate) struct ModuleRule {
    pub(crate) dir: &'static str,
    pub(crate) modules: &'static [&'static str],
    pub(crate) forbidden: &'static [&'static str],
    pub(crate) why: &'static str,
}

/// What an OS gives that a microcontroller has none of: time comes in
/// through an injected clock, concurrency and wakeups through the runtime.
const OS: &[&str] = &["std::thread", "std::time", "std::fs", "std::sync::Mutex"];

/// The DSL compiler's later stages, which no earlier stage may reach.
const AFTER_AST: &[&str] = &[
    "crate::resolve",
    "crate::hir",
    "crate::ir",
    "crate::behavior",
    "crate::aot",
    "crate::export",
    "crate::hotreload",
    "crate::dump",
    "crate::frontend",
];

/// What consumes the DSL compiler's IR: the generated code, the exports,
/// hot reload's diffs and the dumps.
const AFTER_IR: &[&str] = &[
    "crate::aot",
    "crate::export",
    "crate::hotreload",
    "crate::dump",
    "crate::frontend",
];

/// The GPU backends, each the one backend of its build.
const BACKENDS: &[&str] = &[
    "crate::metal",
    "crate::vulkan",
    "crate::d3d12",
    "crate::gles",
    "crate::webgpu",
];

pub(crate) const RULES: &[ModuleRule] = &[
    ModuleRule {
        dir: "crates/ui",
        modules: &[
            "layout",
            "reactive",
            "binding",
            "flush",
            "dirty",
            "structure",
        ],
        forbidden: OS,
        why: "the arena, reactive and layout modules stay MCU-ready",
    },
    ModuleRule {
        dir: "crates/text",
        modules: &["shaping", "segment", "line_break", "bidi", "paragraph"],
        forbidden: OS,
        why: "shaping and segmentation stay MCU-ready",
    },
    ModuleRule {
        dir: "crates/ui",
        modules: &[
            "layout",
            "paint",
            "hit_test",
            "reactive",
            "flush",
            "transform",
        ],
        forbidden: &["viso_ende"],
        why: "the frame's hot path passes node, layout and paint data without encoding it",
    },
    ModuleRule {
        dir: "crates/render",
        modules: &["batch", "renderer", "frame", "damage", "cull", "clip"],
        forbidden: &["viso_ende"],
        why: "the frame's hot path passes node, layout and paint data without encoding it",
    },
    ModuleRule {
        dir: "crates/dsl",
        modules: &["syntax"],
        forbidden: &[
            "crate::ast",
            "crate::resolve",
            "crate::hir",
            "crate::ir",
            "crate::behavior",
            "crate::aot",
            "crate::export",
            "crate::hotreload",
            "crate::dump",
            "crate::frontend",
        ],
        why: "the lossless syntax tree knows no later stage",
    },
    ModuleRule {
        dir: "crates/dsl",
        modules: &["ast"],
        forbidden: AFTER_AST,
        why: "the AST knows no later stage",
    },
    // Resolution reads the HIR's types, and the HIR walk lowers behavior and
    // views to their IR as it checks them: neither reaches what consumes the
    // IR.
    ModuleRule {
        dir: "crates/dsl",
        modules: &["resolve", "hir"],
        forbidden: AFTER_IR,
        why: "resolution and the typed HIR know nothing that consumes the IR",
    },
    ModuleRule {
        dir: "crates/gpu",
        modules: &["backend", "retire", "slots", "cpu"],
        forbidden: BACKENDS,
        why: "the backend contract and the software raster name no native backend",
    },
];

/// The crates the scan covers, by directory and crate name.
pub(crate) const SCANNED: &[(&str, &str)] = &[
    ("crates/platform", "viso-platform"),
    ("crates/ui", "viso-ui"),
    ("crates/text", "viso-text"),
    ("crates/render", "viso-render"),
    ("crates/gpu", "viso-gpu"),
    ("crates/dsl", "viso-dsl"),
];

/// Every forbidden path of the scanned crates under `root`, each as
/// `file:line: path in module (why)`.
pub(crate) fn scan(root: &Path, never: &[(&str, &str)]) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for &(dir, name) in SCANNED {
        let crates: Vec<String> = never
            .iter()
            .filter(|(from, _)| *from == name)
            .map(|(_, to)| to.replace('-', "_"))
            .collect();
        let src = root.join(dir).join("src");
        for (file, parsed) in production_files(root, dir)? {
            // A build script is a crate of its own, its root the module.
            let module = if file.starts_with(&src) {
                module_of(&src, &file)
            } else {
                Vec::new()
            };
            let mut paths = Paths {
                module: module.clone(),
                found: Vec::new(),
            };
            paths.visit_file(&parsed);
            let shown = file
                .strip_prefix(root)
                .unwrap_or(&file)
                .display()
                .to_string();
            for (path, in_module, line) in paths.found {
                if let Some(why) = forbidden(dir, &in_module, &path, &crates) {
                    found.push(format!(
                        "{shown}:{line}: `{path}` in `{}` ({why})",
                        shown_module(&in_module)
                    ));
                }
            }
        }
    }
    Ok(found)
}

/// Why `path` is forbidden in `module` of the crate at `dir`, whose `NEVER`
/// targets are `crates`; `None` when it is not.
fn forbidden(dir: &str, module: &[String], path: &str, crates: &[String]) -> Option<String> {
    if crates.iter().any(|c| starts(path, c)) {
        return Some("a crate it must never depend on".to_owned());
    }
    let module = module.join("::");
    RULES
        .iter()
        .filter(|rule| rule.dir == dir)
        .filter(|rule| {
            rule.modules
                .iter()
                .any(|m| m.is_empty() || starts(&module, m))
        })
        .find(|rule| rule.forbidden.iter().any(|f| starts(path, f)))
        .map(|rule| rule.why.to_owned())
}

/// Whether `path` is `prefix` or lies under it.
fn starts(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
}

fn shown_module(module: &[String]) -> String {
    if module.is_empty() {
        "crate".to_owned()
    } else {
        module.join("::")
    }
}

/// The `.rs` files under `dir`, in order.
fn sources(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The module a file under `src` is: `lib.rs` the crate's, `a/mod.rs` and
/// `a.rs` the module `a`, `a/b.rs` the module `a::b`.
fn module_of(src: &Path, file: &Path) -> Vec<String> {
    let relative = file.strip_prefix(src).unwrap_or(file).with_extension("");
    let mut module: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if module
        .last()
        .is_some_and(|last| last == "mod" || last == "lib" || last == "main")
    {
        module.pop();
    }
    module
}

/// The paths a file names, each resolved against its module, with the
/// module it is named in and its line.
struct Paths {
    module: Vec<String>,
    found: Vec<(String, Vec<String>, usize)>,
}

impl Paths {
    /// `segments` named in the current module, resolved.
    fn add(&mut self, segments: &[String], line: usize) {
        let Some(path) = resolve(&self.module, segments) else {
            return;
        };
        self.found.push((path, self.module.clone(), line));
    }

    fn use_tree(&mut self, prefix: &mut Vec<String>, tree: &syn::UseTree, line: usize) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                self.use_tree(prefix, &p.tree, line);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let name = n.ident.to_string();
                if name == "self" {
                    self.add(prefix, line);
                } else {
                    prefix.push(name);
                    self.add(prefix, line);
                    prefix.pop();
                }
            }
            syn::UseTree::Rename(r) => {
                prefix.push(r.ident.to_string());
                self.add(prefix, line);
                prefix.pop();
            }
            syn::UseTree::Glob(_) => self.add(prefix, line),
            syn::UseTree::Group(g) => {
                for tree in &g.items {
                    self.use_tree(prefix, tree, line);
                }
            }
        }
    }
}

/// `segments` named in `module` as a path from its crate (`crate::…`) or
/// from another crate; `None` for a single local name.
fn resolve(module: &[String], segments: &[String]) -> Option<String> {
    let (first, rest) = segments.split_first()?;
    let mut base: Vec<String> = match first.as_str() {
        "crate" => Vec::new(),
        "self" => module.to_vec(),
        "super" => {
            let mut up = module.to_vec();
            up.pop();
            let mut rest = rest;
            while rest.first().is_some_and(|s| s == "super") {
                up.pop();
                rest = &rest[1..];
            }
            let mut path = vec!["crate".to_owned()];
            path.extend(up);
            path.extend(rest.iter().cloned());
            return Some(path.join("::"));
        }
        _ if rest.is_empty() => return None,
        _ => return Some(segments.join("::")),
    };
    base.extend(rest.iter().cloned());
    let mut path = vec!["crate".to_owned()];
    path.extend(base);
    Some(path.join("::"))
}

/// The game's crates, as Rust names them.
const GAME_CRATES: &[&str] = &["viso_game", "viso_game_view"];

/// What a string naming the game holds: its `.vs` library, or a crate's path.
const GAME_STRINGS: &[&str] = &["viso::game", "viso_game"];

/// The files whose strings may name the game's library, and why.
const GAME_STRINGS_ALLOWED: &[(&str, &str)] = &[(
    "crates/dsl/src/diag/codes.rs",
    "`viso explain`'s examples of the system rules the compiler checks import \
     their hooks from the official game library",
)];

/// Every name of the game in the production sources of the crates at
/// `dirs` under `root`, each as `file:line: what`: the game is an extension
/// no core crate knows of.
pub(crate) fn game_names(root: &Path, dirs: &[&str]) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for dir in dirs {
        let src = root.join(dir).join("src");
        if !src.is_dir() {
            continue;
        }
        for (file, ast) in production_files(root, dir)? {
            let shown = shown(root, &file);
            let mut names = GameNames {
                strings: !GAME_STRINGS_ALLOWED.iter().any(|(f, _)| *f == shown),
                found: Vec::new(),
            };
            names.visit_file(&ast);
            for (line, what) in names.found {
                found.push(format!("{shown}:{line}: {what} (the game is an extension)"));
            }
        }
        // `.vs` sources a crate embeds: an import of the game's library.
        for file in vs_sources(&src)? {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            for (i, line) in text.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if GAME_STRINGS.iter().any(|g| code.contains(g)) {
                    found.push(format!(
                        "{}:{}: `{}` (the game is an extension)",
                        shown(root, &file),
                        i + 1,
                        code.trim()
                    ));
                }
            }
        }
    }
    Ok(found)
}

/// The production sources of the crate at `dir` under `root`, parsed:
/// every `.rs` file under its `src` and its build script, less the files
/// of its out-of-line test-only modules (`#[cfg(test)] mod tests;`).
fn production_files(root: &Path, dir: &str) -> Result<Vec<(PathBuf, syn::File)>, String> {
    let src = root.join(dir).join("src");
    let mut files = if src.is_dir() {
        sources(&src)?
    } else {
        Vec::new()
    };
    let build = root.join(dir).join("build.rs");
    if build.is_file() {
        files.push(build);
    }
    // Every file read first: a test-only module's file is known only from
    // the file declaring it.
    let mut parsed = Vec::with_capacity(files.len());
    let mut test_only: Vec<PathBuf> = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        let ast =
            syn::parse_file(&text).map_err(|e| format!("cannot parse {}: {e}", file.display()))?;
        test_only.extend(test_modules(&file, &ast));
        parsed.push((file, ast));
    }
    parsed.retain(|(file, _)| {
        !test_only
            .iter()
            .any(|t| file.starts_with(t) || *file == t.with_extension("rs"))
    });
    Ok(parsed)
}

fn shown(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .display()
        .to_string()
}

/// The paths of the out-of-line test-only modules `ast`, the file `file`,
/// declares: `a/b` for `#[cfg(test)] mod b;` in `a.rs` or `a/mod.rs`, a
/// file `a/b.rs` or a directory `a/b/`.
fn test_modules(file: &Path, ast: &syn::File) -> Vec<PathBuf> {
    let dir = match file.file_stem().and_then(|s| s.to_str()) {
        Some("lib" | "main" | "mod" | "build") => file.parent().map(Path::to_owned),
        _ => Some(file.with_extension("")),
    };
    let Some(dir) = dir else {
        return Vec::new();
    };
    ast.items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Mod(m) if m.content.is_none() && is_test(&m.attrs) => {
                Some(dir.join(m.ident.to_string()))
            }
            _ => None,
        })
        .collect()
}

/// The `.vs` files under `dir`.
fn vs_sources(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries =
            std::fs::read_dir(&dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "vs") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The game's names a file's production code holds, with their lines.
struct GameNames {
    /// Whether its strings are read.
    strings: bool,
    found: Vec<(usize, String)>,
}

impl GameNames {
    fn ident(&mut self, ident: &proc_macro2::Ident) {
        let name = ident.to_string();
        if GAME_CRATES.contains(&name.as_str()) {
            self.found
                .push((ident.span().start().line, format!("the crate `{name}`")));
        }
    }

    fn string(&mut self, value: &str, line: usize) {
        if self.strings && GAME_STRINGS.iter().any(|g| value.contains(g)) {
            self.found.push((line, format!("the string {value:?}")));
        }
    }

    /// A macro's tokens, which the parse leaves unread.
    fn tokens(&mut self, tokens: proc_macro2::TokenStream) {
        for token in tokens {
            match token {
                proc_macro2::TokenTree::Ident(ident) => self.ident(&ident),
                proc_macro2::TokenTree::Literal(literal) => {
                    let line = literal.span().start().line;
                    if let Ok(lit) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                        self.string(&lit.value(), line);
                    }
                }
                proc_macro2::TokenTree::Group(group) => self.tokens(group.stream()),
                proc_macro2::TokenTree::Punct(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for GameNames {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            syn::visit::visit_item(self, item);
        }
    }

    // Doc comments may tell of the game.
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}

    fn visit_ident(&mut self, ident: &'ast proc_macro2::Ident) {
        self.ident(ident);
    }

    fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
        self.string(&lit.value(), lit.span().start().line);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        syn::visit::visit_path(self, &mac.path);
        self.tokens(mac.tokens.clone());
    }
}

/// The attributes of `item`, for the kinds test code comes as.
fn item_attrs(item: &syn::Item) -> Option<&[syn::Attribute]> {
    Some(match item {
        syn::Item::Fn(f) => &f.attrs,
        syn::Item::Mod(m) => &m.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Use(u) => &u.attrs,
        syn::Item::Const(c) => &c.attrs,
        syn::Item::Static(s) => &s.attrs,
        syn::Item::Struct(s) => &s.attrs,
        syn::Item::Enum(e) => &e.attrs,
        syn::Item::Trait(t) => &t.attrs,
        _ => return None,
    })
}

/// Whether `attrs` mark test code: `#[test]`, or a `#[cfg(..)]` only a
/// test build meets (`test`, `all(test, ..)`).
pub(crate) fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if attr.path().is_ident("test") {
            return true;
        }
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| needs_test(&meta))
    })
}

/// Whether the cfg predicate `meta` holds only when `test` does.
fn needs_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(p) => p.is_ident("test"),
        syn::Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|parts| parts.iter().any(needs_test)),
        _ => false,
    }
}

impl<'ast> Visit<'ast> for Paths {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        if !item_attrs(item).is_some_and(is_test) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        // An out-of-line module is its own file.
        if item.content.is_some() {
            self.module.push(item.ident.to_string());
            syn::visit::visit_item_mod(self, item);
            self.module.pop();
        }
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let line = item.use_token.span.start().line;
        self.use_tree(&mut Vec::new(), &item.tree, line);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let line = path
            .segments
            .first()
            .map_or(0, |s| s.ident.span().start().line);
        self.add(&segments, line);
        syn::visit::visit_path(self, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(module: &[&str], source: &str) -> Vec<String> {
        let mut paths = Paths {
            module: module.iter().map(|s| (*s).to_owned()).collect(),
            found: Vec::new(),
        };
        paths.visit_file(&syn::parse_file(source).unwrap());
        paths.found.into_iter().map(|(path, _, _)| path).collect()
    }

    #[test]
    fn paths_resolve_against_their_module_and_tests_are_left_out() {
        let found = named(
            &["layout", "flex"],
            "use std::{thread, time::Instant};\n\
             use super::grid::Track;\n\
             use self::inner::*;\n\
             fn f() { let _ = viso_ende::Encoder::new(); std::fs::read(\"x\"); }\n\
             #[cfg(test)] mod tests { use std::sync::Mutex; }\n\
             #[test] fn t() { std::thread::sleep(); }\n",
        );
        assert!(found.contains(&"std::thread".to_owned()), "{found:?}");
        assert!(
            found.contains(&"std::time::Instant".to_owned()),
            "{found:?}"
        );
        assert!(
            found.contains(&"crate::layout::grid::Track".to_owned()),
            "{found:?}"
        );
        assert!(
            found.contains(&"crate::layout::flex::inner".to_owned()),
            "{found:?}"
        );
        assert!(
            found.contains(&"viso_ende::Encoder::new".to_owned()),
            "{found:?}"
        );
        assert!(found.contains(&"std::fs::read".to_owned()), "{found:?}");
        assert!(!found.iter().any(|p| p.contains("Mutex")), "{found:?}");
        assert_eq!(
            found
                .iter()
                .filter(|p| p.starts_with("std::thread"))
                .count(),
            1
        );
    }

    #[test]
    fn a_module_rule_and_a_never_crate_are_forbidden() {
        let module = |m: &str| m.split("::").map(str::to_owned).collect::<Vec<_>>();
        let never = ["viso_widgets".to_owned()];
        assert!(
            forbidden(
                "crates/ui",
                &module("layout::flex"),
                "std::time::Instant",
                &never
            )
            .is_some()
        );
        assert!(forbidden("crates/ui", &module("window"), "std::time::Instant", &never).is_none());
        assert!(
            forbidden(
                "crates/ui",
                &module("window"),
                "viso_widgets::Button",
                &never
            )
            .is_some()
        );
        assert!(forbidden("crates/ui", &module("window"), "viso_widgets_extra", &never).is_none());
        assert!(forbidden("crates/dsl", &module("syntax::cst"), "crate::hir::Ty", &[]).is_some());
        assert!(forbidden("crates/dsl", &module("hir"), "crate::syntax::Node", &[]).is_none());
        assert!(
            forbidden(
                "crates/dsl",
                &module("hir::view"),
                "crate::behavior::Site",
                &[]
            )
            .is_none()
        );
        assert!(
            forbidden(
                "crates/dsl",
                &module("hir::view"),
                "crate::hotreload::Plan",
                &[]
            )
            .is_some()
        );
        assert!(
            forbidden(
                "crates/gpu",
                &module("backend"),
                "crate::metal::Device",
                &[]
            )
            .is_some()
        );
    }

    #[test]
    fn a_file_is_its_module() {
        let src = Path::new("/w/src");
        assert!(module_of(src, Path::new("/w/src/lib.rs")).is_empty());
        assert_eq!(module_of(src, Path::new("/w/src/layout.rs")), ["layout"]);
        assert_eq!(module_of(src, Path::new("/w/src/paint/mod.rs")), ["paint"]);
        assert_eq!(
            module_of(src, Path::new("/w/src/paint/glyph.rs")),
            ["paint", "glyph"]
        );
    }

    #[test]
    fn the_game_is_found_in_paths_strings_and_macros_but_not_docs_or_tests() {
        let source = "/// Runs a `viso::game` system.\n\
             use viso_game::Scheduler;\n\
             fn f() { let _ = \"viso::game::kit\"; }\n\
             fn g() { let _ = format!(\"{}\", ::viso_game_view::HOST.binding); }\n\
             fn h() { println!(\"import viso::game::{{FixedUpdate}}\"); }\n\
             #[cfg(test)] mod tests { use viso_game::World; }\n";
        let parsed = syn::parse_file(source).expect("parses");
        let mut names = GameNames {
            strings: true,
            found: Vec::new(),
        };
        names.visit_file(&parsed);
        let lines: Vec<usize> = names.found.iter().map(|(line, _)| *line).collect();
        assert_eq!(lines, [2, 3, 4, 5], "{:?}", names.found);
    }

    #[test]
    fn production_files_take_the_build_script_and_leave_out_test_modules() {
        let root = std::env::temp_dir().join(format!("xtask-prod-{}", std::process::id()));
        let src = root.join("c/src");
        std::fs::create_dir_all(src.join("tests")).unwrap();
        std::fs::write(src.join("lib.rs"), "mod a;\n#[cfg(test)]\nmod tests;\n").unwrap();
        std::fs::write(src.join("a.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(src.join("tests.rs"), "mod more;\n").unwrap();
        std::fs::write(src.join("tests/more.rs"), "fn g() {}\n").unwrap();
        std::fs::write(root.join("c/build.rs"), "fn main() {}\n").unwrap();
        let mut got: Vec<String> = production_files(&root, "c")
            .unwrap()
            .into_iter()
            .map(|(f, _)| shown(&root, &f))
            .collect();
        got.sort();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(got, ["c/build.rs", "c/src/a.rs", "c/src/lib.rs"]);
    }

    #[test]
    fn test_only_code_is_cfg_test_or_all_of_it_and_its_out_of_line_modules() {
        let attrs = |src: &str| syn::parse_str::<syn::ItemFn>(src).unwrap().attrs;
        assert!(is_test(&attrs("#[cfg(test)] fn f() {}")));
        assert!(is_test(&attrs(
            "#[cfg(all(test, feature = \"x\"))] fn f() {}"
        )));
        assert!(!is_test(&attrs(
            "#[cfg(any(test, feature = \"x\"))] fn f() {}"
        )));
        assert!(!is_test(&attrs("#[cfg(feature = \"x\")] fn f() {}")));
        let ast = syn::parse_file("#[cfg(test)] mod tests;\nmod real;\n").unwrap();
        assert_eq!(
            test_modules(Path::new("src/lib.rs"), &ast),
            [PathBuf::from("src/tests")]
        );
        assert_eq!(
            test_modules(Path::new("src/store.rs"), &ast),
            [PathBuf::from("src/store/tests")]
        );
    }
}
