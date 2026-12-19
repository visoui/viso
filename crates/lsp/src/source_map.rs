//! Open-document tracking: the `FileId` / `SourceMap` boundary (net-new piece 3).
//!
//! The `viso-dsl` frontend is single-source: it has no notion of a file handle.
//! A language server, by contrast, tracks a set of open documents addressed by URI
//! and mutated by incremental edits. This module is that thin boundary — it assigns
//! each open document a [`FileId`], holds its current text alongside the derived
//! frontend artifacts ([`OpenDoc`]), and re-derives them on edit.
//!
//! Each document is resolved as its own single-module graph for
//! goto/references/rename, which answer within one document. Its diagnostics
//! compile it with the modules it imports, read from the `.vs` files of the
//! Cargo package it belongs to, so an import of a sibling module resolves.
//!
//! Re-deriving on edit is a full re-tokenize → re-parse → re-resolve. The frontend
//! does offer incremental relexing ([`reparse_tokens`](viso_dsl::reparse_tokens)),
//! but editor edits are rare next to frame work and a document is small, so the
//! simpler full path is the right cold-path choice here; switching to
//! incremental is a transparent optimization behind this same interface.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use viso_dsl::Diagnostic;
use viso_dsl::LineIndex;
use viso_dsl::Parse;
use viso_dsl::frontend::{Origin, Siblings, compile_parsed_in};
use viso_dsl::native_package;
use viso_dsl::resolve::{
    ModuleGraph, ModulePath, NameInterner, ResolvedModule, SourceUnit, resolve,
};
use viso_dsl::schema::Natives;
use viso_dsl::syntax::grammar::parse;
use viso_dsl::tokenize;

use crate::actions::origin;
use crate::index::ReferenceIndex;

/// A stable identifier for an open document, assigned by [`SourceMap::open`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    /// The raw index behind this id.
    #[inline]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// One open document and everything derived from its current text: the line index
/// for position conversion, the parse tree (lossless CST + parse diagnostics), the
/// resolved module (symbol table, resolved refs, declaration spans, resolve
/// diagnostics), and the reverse [`ReferenceIndex`] over it.
pub struct OpenDoc {
    /// The document's current full text.
    pub source: String,
    /// Byte ↔ line/column ↔ UTF-16 index over `source`.
    pub line_index: LineIndex,
    /// The parse result: lossless green tree plus parse diagnostics.
    pub parse: Parse,
    /// The resolved module: symbol table, resolved references, declaration spans,
    /// and resolution diagnostics.
    pub resolved: ResolvedModule,
    /// Reverse def→use index and declaration spans over `resolved`.
    pub index: ReferenceIndex,
    /// Every diagnostic a full check of the document raises, from parsing
    /// through the shader compiler, as `viso check` reports them.
    pub diagnostics: Vec<Diagnostic>,
    /// The native registry the document resolved against.
    pub natives: Arc<Natives>,
    /// The module path the document compiles as.
    module: Vec<String>,
    /// The structured-edit view of `source`, made by the first request that
    /// needs it and kept while the text stays: a code action on every cursor
    /// move reuses its compile.
    edit: OnceCell<viso_dsl::edit::Document>,
}

impl OpenDoc {
    /// Every diagnostic of the document.
    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.iter()
    }

    /// The structured-edit view of the current text.
    pub fn edit_doc(&self) -> &viso_dsl::edit::Document {
        self.edit.get_or_init(|| {
            viso_dsl::edit::Document::new(self.source.clone(), &origin(&self.module))
        })
    }

    /// Derives every artifact from source text, resolving it as a single-module
    /// graph under `module_path`, against the native packages of the Cargo
    /// package whose manifest is `manifest` once a path needs them. Its
    /// diagnostics read the modules it imports from that package's `.vs` files.
    fn derive(source: String, module_path: &[&str], manifest: Option<&Path>) -> OpenDoc {
        let siblings = manifest
            .and_then(Path::parent)
            .map_or(Siblings::None, |root| Siblings::Dir(root.to_path_buf()));
        native_package::link_with(
            manifest,
            |natives| OpenDoc::derive_in(source.clone(), module_path, &siblings, natives),
            |doc, visit| doc.diagnostics.iter_mut().for_each(visit),
        )
        .made
    }

    /// [`derive`](Self::derive) against `natives`, the imported modules read
    /// from `siblings`.
    fn derive_in(
        source: String,
        module_path: &[&str],
        siblings: &Siblings,
        natives: Arc<Natives>,
    ) -> OpenDoc {
        let line_index = LineIndex::new(&source);
        let parse_result = parse(&tokenize(&source), &source);
        let mut interner = NameInterner::new();
        let path = ModulePath::intern(&mut interner, module_path);
        let mut units = vec![SourceUnit::new(path, parse_result.clone())];
        let graph = ModuleGraph::build_with(&units, &interner, natives.clone(), "");
        let mut resolved = resolve(&graph, &mut units, &mut interner, "");
        // A single-unit graph resolves to exactly one module.
        let resolved = resolved.pop().unwrap_or_else(|| ResolvedModule {
            table: Default::default(),
            refs: Vec::new(),
            decls: Vec::new(),
            errors: Vec::new(),
            deferred: Vec::new(),
        });
        let index = ReferenceIndex::build(&resolved);
        let module: Vec<String> = module_path.iter().map(|s| s.to_string()).collect();
        let compiled_as = Origin {
            siblings: siblings.clone(),
            ..origin(&module)
        };
        let diagnostics =
            compile_parsed_in(&source, parse_result.clone(), &compiled_as, natives.clone())
                .diagnostics;
        OpenDoc {
            source,
            line_index,
            parse: parse_result,
            resolved,
            index,
            diagnostics,
            natives,
            module,
            edit: OnceCell::new(),
        }
    }
}

/// The set of open documents, addressed by [`FileId`].
#[derive(Default)]
pub struct SourceMap {
    docs: HashMap<FileId, OpenDoc>,
    next_id: u32,
}

impl SourceMap {
    /// An empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a document with the given text, deriving its artifacts, and returns its
    /// fresh [`FileId`]. `module_path` names the module the document resolves as,
    /// `manifest` the Cargo package it belongs to, whose native packages it can
    /// call.
    pub fn open(
        &mut self,
        source: String,
        module_path: &[&str],
        manifest: Option<&Path>,
    ) -> FileId {
        let id = FileId(self.next_id);
        self.next_id += 1;
        self.docs
            .insert(id, OpenDoc::derive(source, module_path, manifest));
        id
    }

    /// Replaces an open document's full text and re-derives its artifacts. A no-op if
    /// `id` is not open.
    pub fn update(
        &mut self,
        id: FileId,
        source: String,
        module_path: &[&str],
        manifest: Option<&Path>,
    ) {
        if self.docs.contains_key(&id) {
            self.docs
                .insert(id, OpenDoc::derive(source, module_path, manifest));
        }
    }

    /// Closes a document, dropping its artifacts.
    pub fn close(&mut self, id: FileId) {
        self.docs.remove(&id);
    }

    /// The open document for `id`, if any.
    pub fn get(&self, id: FileId) -> Option<&OpenDoc> {
        self.docs.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_import_naming_nothing_is_a_diagnostic() {
        let mut map = SourceMap::new();
        let id = map.open(
            "import nothere;\ncomponent C {}\n".to_string(),
            &["m"],
            None,
        );
        let codes: Vec<&str> = map.get(id).unwrap().diagnostics().map(|d| d.code).collect();
        assert_eq!(codes, ["E2001"]);
    }

    #[test]
    fn an_import_of_a_sibling_module_resolves_from_the_package() {
        let root = std::env::temp_dir().join(format!("viso-lsp-siblings-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let manifest = root.join("Cargo.toml");
        std::fs::write(
            &manifest,
            "[package]\nname = \"app\"\nversion = \"0.0.0\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/model.vs"),
            "export record Item { id: I64 }\n",
        )
        .unwrap();
        let mut map = SourceMap::new();
        let id = map.open(
            "import model::{Item}\ncomponent C {\n  state items: List<Item> = []\n}\n".to_string(),
            &["app"],
            Some(&manifest),
        );
        let errors: Vec<&Diagnostic> = map
            .get(id)
            .unwrap()
            .diagnostics()
            .filter(|d| d.severity == viso_dsl::Severity::Error)
            .collect();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(errors.is_empty(), "{errors:#?}");
    }

    #[test]
    fn open_update_close_lifecycle() {
        let mut map = SourceMap::new();
        let id = map.open(
            "component C {\n  state count = 0;\n}\n".to_string(),
            &["m"],
            None,
        );
        assert!(map.get(id).is_some());
        // An edit re-derives: the new source has an extra member the index sees.
        map.update(
            id,
            "component C {\n  state count = 0;\n  computed d = count;\n}\n".to_string(),
            &["m"],
            None,
        );
        let doc = map.get(id).expect("still open");
        assert!(
            doc.source.contains("computed d"),
            "update replaced the text"
        );
        // The reverse index now has a use of `count` from the computed.
        assert!(
            !doc.resolved.refs.is_empty(),
            "resolution ran on the updated text"
        );
        map.close(id);
        assert!(map.get(id).is_none());
    }

    #[test]
    fn update_of_unopened_file_is_noop() {
        let mut map = SourceMap::new();
        map.update(FileId(999), "component C {}".to_string(), &["m"], None);
        assert!(map.get(FileId(999)).is_none());
    }
}
