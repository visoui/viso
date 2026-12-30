//! The state `check-deps` lets live in a thread local.
//!
//! The UI runs on one thread, so a thread local is app-wide state: it belongs
//! in the driver or a window unless a free function or a view's build must
//! read it. Every `thread_local!` static in a crate's
//! sources, test code (`#[cfg(test)]` and `#[test]` items, and modules
//! declared under `#[cfg(test)]`) aside, must be listed in [`REGISTERED`]; a
//! static that is not, or an entry naming one that is gone, fails the check.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use syn::visit::Visit;

use crate::imports::is_test;

/// Every thread-local static outside test code, by file under the workspace
/// root and name.
pub(crate) const REGISTERED: &[(&str, &str)] = &[
    ("crates/behavior/src/theme.rs", "DARK_THEME"),
    ("crates/behavior/src/theme.rs", "DEFAULT"),
    ("crates/dom/src/island.rs", "CROSSING"),
    ("crates/dom/src/lib.rs", "OFFERED"),
    ("crates/dom/src/lib.rs", "OPEN"),
    ("crates/dom/src/lib.rs", "WAITING"),
    ("crates/dsl/src/frontend.rs", "PARSED"),
    ("crates/dsl/src/hir/lower/shader/library.rs", "LIBRARY"),
    ("crates/dsl/src/resolve/prelude.rs", "PARSED"),
    ("crates/dsl/src/resolve/prelude.rs", "RESOLVED"),
    ("crates/gpu/src/webgpu.rs", "PREPARED"),
    ("crates/gpu/src/webgpu.rs", "PREPARING"),
    ("crates/platform/src/backend/android/clipboard.rs", "STATE"),
    ("crates/platform/src/backend/android/mod.rs", "LOOP"),
    ("crates/platform/src/backend/ios/clipboard.rs", "OWNED"),
    ("crates/platform/src/backend/ios/mod.rs", "LOOP"),
    ("crates/platform/src/backend/macos.rs", "CUSTOM_CURSORS"),
    ("crates/platform/src/backend/macos.rs", "IN_TURN"),
    (
        "crates/platform/src/backend/macos.rs",
        "TITLEBAR_CONTAINER_SUBCLASS",
    ),
    ("crates/platform/src/backend/web/mod.rs", "CAUGHT"),
    ("crates/platform/src/backend/web/mod.rs", "IGNORE_REJECTION"),
    ("crates/platform/src/backend/web/mod.rs", "IMAGE_CURSORS"),
    ("crates/platform/src/backend/web/mod.rs", "LOOP"),
    ("crates/platform/src/backend/web/mod.rs", "PAGE"),
    ("crates/platform/src/backend/windows/clipboard.rs", "OWNED"),
    ("crates/platform/src/backend/windows/links.rs", "QUEUE"),
    ("crates/platform/src/backend/windows/mod.rs", "TIMER"),
    (
        "crates/platform/src/backend/windows/system.rs",
        "IMAGE_CURSORS",
    ),
    ("crates/platform/src/backend/windows/tray.rs", "REGISTERED"),
    ("crates/platform/src/stdio.rs", "PENDING"),
    ("crates/platform/src/thread.rs", "COUNTER"),
    ("crates/platform/src/thread.rs", "ON_MESSAGE"),
    ("crates/platform/src/thread.rs", "WORKERS"),
    ("crates/render/src/primitive.rs", "TESSELLATION"),
    ("crates/runtime/src/clock.rs", "HELD"),
    ("crates/runtime/src/clock.rs", "PENDING"),
    ("crates/shader/src/program/interp/mod.rs", "REGS"),
    ("crates/ui/src/color_plane.rs", "MESHES"),
    ("crates/ui/src/dialog.rs", "ASKED"),
    ("crates/ui/src/dialog.rs", "WITHDRAWN"),
    ("crates/ui/src/node.rs", "NEXT_OWNER"),
    ("crates/ui/src/persisted.rs", "BLOBS"),
    ("crates/ui/src/plot.rs", "PAINTED"),
    ("crates/ui/src/state_origin.rs", "ALLOCATED"),
    ("crates/ui/src/state_origin.rs", "SITES"),
    ("crates/ui/src/tooltip.rs", "TIPS"),
    ("crates/ui/src/work.rs", "RUNNING"),
    ("crates/ui/src/work.rs", "URGENCY"),
    ("crates/view/src/appearance.rs", "INSTALLED"),
    ("crates/view/src/clipboard.rs", "INSTALLED"),
    ("crates/view/src/host.rs", "MODULES"),
    ("crates/view/src/mounts.rs", "MOUNTS"),
    ("crates/view/src/persistence.rs", "ABSENT"),
    ("crates/view/src/persistence.rs", "REPORTS"),
    ("crates/view/src/persistence.rs", "STORE"),
    ("crates/view/src/session.rs", "DEVICES"),
    ("crates/view/src/session.rs", "FAULTS"),
    ("crates/view/src/session.rs", "HISTORY"),
    ("crates/view/src/shell.rs", "INSTALLED"),
    ("crates/view/src/source_edit.rs", "ASKED"),
    ("crates/view/src/source_edit.rs", "OPEN"),
    ("crates/view/src/tick_capture.rs", "CAPTURE"),
    ("crates/view/src/timers.rs", "INSTALLED"),
    ("crates/viso/src/dialog.rs", "STYLE"),
    ("crates/viso/src/documents.rs", "ASKED"),
    ("crates/viso/src/dom.rs", "OFFERED"),
    ("crates/viso/src/paged.rs", "ASKED"),
    ("crates/viso/src/paged.rs", "MARKS"),
    ("crates/viso/src/places.rs", "STORE"),
    ("crates/viso/src/profile.rs", "ORIGIN"),
    ("crates/viso/src/profile.rs", "SPANS"),
    ("crates/viso/src/services.rs", "NONE"),
    ("crates/viso/src/shell.rs", "ASKED"),
    ("crates/viso/src/test_support.rs", "ALT_ACCESS"),
    ("crates/viso/src/test_support.rs", "FRAME_PROBE"),
    ("crates/viso/src/test_support.rs", "LOSE_DEVICE"),
    ("extras/game/sim/src/kit/terrain.rs", "RECENT"),
    ("extras/game/sim/src/pool.rs", "WORKER"),
    ("extras/game/sim/src/storage/nodes.rs", "NEXT"),
    ("extras/game/view/src/report.rs", "REPORT"),
    ("extras/game/view/src/session.rs", "AUDIO"),
    ("extras/game/view/src/session.rs", "MOUNTED"),
    ("extras/game/view/src/threaded.rs", "EXECUTOR"),
    ("extras/map/src/load.rs", "SCRATCH"),
    ("extras/map/src/view/mod.rs", "AROUND"),
    ("extras/math/src/typeset.rs", "KEPT_BOXES"),
    ("extras/webview/src/os/linux.rs", "VIEWS"),
];

/// The unregistered thread locals and the stale entries of [`REGISTERED`]
/// in the crates at `dirs` under `root`.
pub(crate) fn check(root: &Path, dirs: &[&str]) -> Result<Vec<String>, String> {
    let found = scan(root, dirs)?;
    let registered: BTreeSet<(String, String)> = REGISTERED
        .iter()
        .map(|&(file, name)| (file.to_owned(), name.to_owned()))
        .collect();
    let mut out = Vec::new();
    for (file, name) in found.difference(&registered) {
        out.push(format!(
            "UNREGISTERED THREAD STATE: `{name}` in {file} — app state belongs in the driver or a \
             window; if a free function or a view's build must read it, add \
             it to `REGISTERED` in xtask/src/thread_scope.rs"
        ));
    }
    for (file, name) in registered.difference(&found) {
        out.push(format!(
            "STALE THREAD STATE ENTRY: `{name}` in {file} is listed in xtask/src/thread_scope.rs \
             but no longer declared"
        ));
    }
    Ok(out)
}

/// Every thread-local static of the crates at `dirs`, outside test code.
fn scan(root: &Path, dirs: &[&str]) -> Result<BTreeSet<(String, String)>, String> {
    let mut parsed = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        crate::rust_files(&root.join(dir).join("src"), &mut files);
        files.sort();
        for file in files {
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let syntax = syn::parse_file(&text)
                .map_err(|e| format!("cannot parse {}: {e}", file.display()))?;
            parsed.push((file, syntax));
        }
    }
    // A module declared under `#[cfg(test)]` in its own file is test code.
    let mut test_files = BTreeSet::new();
    for (file, syntax) in &parsed {
        let mut mods = TestMods {
            dir: module_dir(file),
            found: &mut test_files,
        };
        mods.visit_file(syntax);
    }
    let mut found = BTreeSet::new();
    for (file, syntax) in &parsed {
        if test_files.contains(file) {
            continue;
        }
        let mut locals = Locals { names: Vec::new() };
        locals.visit_file(syntax);
        let shown = file
            .strip_prefix(root)
            .unwrap_or(file)
            .display()
            .to_string()
            .replace('\\', "/");
        found.extend(locals.names.into_iter().map(|name| (shown.clone(), name)));
    }
    Ok(found)
}

/// The directory a file's out-of-line child modules live in: its own for
/// `mod.rs`, `lib.rs` and `main.rs`, else the one named after it.
fn module_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(Path::new("")).to_owned();
    match file.file_stem().and_then(|s| s.to_str()) {
        Some("mod" | "lib" | "main") | None => parent,
        Some(stem) => parent.join(stem),
    }
}

/// The files of the out-of-line modules a file declares under `#[cfg(test)]`.
struct TestMods<'a> {
    dir: PathBuf,
    found: &'a mut BTreeSet<PathBuf>,
}

impl<'ast> Visit<'ast> for TestMods<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if item.content.is_none() && is_test(&item.attrs) {
            let name = item.ident.to_string();
            self.found.insert(self.dir.join(format!("{name}.rs")));
            self.found.insert(self.dir.join(&name).join("mod.rs"));
        }
    }
}

/// The statics of the `thread_local!` invocations outside test items.
struct Locals {
    names: Vec<String>,
}

impl Locals {
    fn take(&mut self, mac: &syn::Macro) {
        if mac
            .path
            .segments
            .last()
            .is_none_or(|s| s.ident != "thread_local")
        {
            return;
        }
        // A declaration is `static NAME: Type = init;`: the name follows the
        // keyword, and nothing up to its `;` (a `'static` in its type) starts
        // another.
        let (mut after_static, mut in_decl) = (false, false);
        for token in mac.tokens.clone() {
            match token {
                proc_macro2::TokenTree::Punct(p) if p.as_char() == ';' => in_decl = false,
                _ if in_decl => {}
                proc_macro2::TokenTree::Ident(ident) if ident == "static" => after_static = true,
                proc_macro2::TokenTree::Ident(ident) if after_static && ident != "mut" => {
                    self.names.push(ident.to_string());
                    (after_static, in_decl) = (false, true);
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Locals {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let attrs = match item {
            syn::Item::Fn(f) => &f.attrs,
            syn::Item::Mod(m) => &m.attrs,
            syn::Item::Impl(i) => &i.attrs,
            syn::Item::Macro(m) => &m.attrs,
            _ => return syn::visit::visit_item(self, item),
        };
        if !is_test(attrs) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if !is_test(&item.attrs) {
            syn::visit::visit_impl_item_fn(self, item);
        }
    }

    fn visit_stmt_macro(&mut self, stmt: &'ast syn::StmtMacro) {
        if !is_test(&stmt.attrs) {
            self.take(&stmt.mac);
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.take(mac);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(source: &str) -> Vec<String> {
        let mut locals = Locals { names: Vec::new() };
        locals.visit_file(&syn::parse_file(source).unwrap());
        locals.names
    }

    #[test]
    fn finds_the_statics_of_every_thread_local_outside_tests() {
        let found = names(
            "thread_local! { static A: &'static str = \"\"; pub(crate) static mut B: u8 = 0; }\n\
             fn f() { std::thread_local! { static C: u8 = 0; } }\n\
             #[cfg(test)] mod tests { thread_local! { static D: u8 = 0; } }\n\
             #[test] fn t() { thread_local! { static E: u8 = 0; } }",
        );
        assert_eq!(found, ["A", "B", "C"]);
    }

    #[test]
    fn a_module_declared_for_tests_is_skipped() {
        let mut found = BTreeSet::new();
        let mut mods = TestMods {
            dir: PathBuf::from("src/a"),
            found: &mut found,
        };
        mods.visit_file(&syn::parse_file("#[cfg(test)] mod tests; mod real;").unwrap());
        assert!(found.contains(Path::new("src/a/tests.rs")));
        assert!(!found.contains(Path::new("src/a/real.rs")));
    }
}
