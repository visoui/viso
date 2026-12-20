//! The standard prelude: the types every module names without an import — input
//! geometry and state, the payloads of the standard and built-in widget events, and
//! the adaptive environment a view reads as `env`.
//!
//! It is ordinary `.vs` source (`prelude.vs`) resolved like a module of the `viso`
//! package, so its [`SymbolId`](super::SymbolId)s are durable and every consumer that
//! loads it — the resolver for name lookup, lowering for the declarations' fields and
//! variants — agrees on them. A module's own declarations and its imports shadow a
//! prelude name.

use super::resolver::{ResolvedModule, resolve_standalone};
use super::symbol::{SymbolIdentity, SymbolKind, fingerprint};
use super::{NameInterner, Namespace, SymbolId};
use crate::ast::{AstNode, CompilationUnit};
use crate::syntax::cst::GreenNode;
use crate::syntax::grammar::parse;
use crate::syntax::{SyntaxNode, tokenize};
use std::rc::Rc;

/// The package and module identity of the prelude's declarations.
pub(crate) const PRELUDE_MODULE: &str = "viso";

const SOURCE: &str = include_str!("prelude.vs");

/// The prelude record a view's `env` is typed by.
pub(crate) fn environment() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "Environment",
    })
}

/// The prelude record a view's `theme` is typed by.
pub(crate) fn theme_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "Theme",
    })
}

/// The prelude record of a box's insets, which a length stands for as `all`
/// of it.
pub(crate) fn edge_insets_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "EdgeInsets",
    })
}

/// The prelude record of a box's corner radii, which a length stands for as
/// `all` of it.
pub(crate) fn corner_radius_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "CornerRadius",
    })
}

/// The prelude enum of a grid track, which `tracks(count, track)` repeats.
pub(crate) fn track_enum() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Enum,
        decl_path: "Track",
    })
}

/// The prelude enum of an axis's sizing, which a length stands for as
/// `fixed` of it.
pub(crate) fn sizing_enum() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Enum,
        decl_path: "Sizing",
    })
}

/// The prelude enum of a background layer, which a `Color` stands for as
/// `color` of it.
pub(crate) fn fill_enum() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Enum,
        decl_path: "Fill",
    })
}

/// The prelude record of a raster asset, which only `asset("…")` makes.
pub(crate) fn image_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "ImageAsset",
    })
}

/// The prelude record of a vector asset, which only `asset("…")` makes.
pub(crate) fn svg_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "SvgAsset",
    })
}

/// The prelude record of a glTF model asset, which only `asset("…")` makes.
pub(crate) fn model_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "ModelAsset",
    })
}

/// The prelude record of a sound asset, which only `asset("…")` makes.
pub(crate) fn sound_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "SoundAsset",
    })
}

/// The prelude record of a colour table asset, which only `asset("…")`
/// makes.
pub(crate) fn look_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "LookAsset",
    })
}

/// The prelude record `name`, which a native signature names
/// ([`SchemaTy::Prelude`](viso_behavior::native::SchemaTy::Prelude)).
pub(crate) fn record(name: &str) -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: name,
    })
}

/// The prelude record of a video asset, which only `asset("…")` makes.
pub(crate) fn video_record() -> SymbolId {
    fingerprint(SymbolIdentity {
        package: PRELUDE_MODULE,
        module_path: PRELUDE_MODULE,
        kind: SymbolKind::Record,
        decl_path: "VideoAsset",
    })
}

/// The parsed and resolved prelude.
#[derive(Clone)]
pub(crate) struct Prelude {
    pub(crate) unit: CompilationUnit,
    pub(crate) module: ResolvedModule,
}

thread_local! {
    /// The prelude's tree, parsed once a thread: it is the same source every
    /// compile.
    static PARSED: Rc<GreenNode> = {
        let parse = parse(&tokenize(SOURCE), SOURCE);
        debug_assert!(parse.errors.is_empty(), "the prelude does not parse");
        parse.root
    };
}

/// The variant names of the prelude enum `name`, in declaration order;
/// `None` when the prelude declares no enum of that name.
pub fn enum_variants(name: &str) -> Option<Vec<String>> {
    let root = PARSED.with(Rc::clone);
    let unit = CompilationUnit::cast(SyntaxNode::new_root(root))?;
    unit.syntax()
        .descendants()
        .into_iter()
        .filter_map(crate::ast::EnumDecl::cast)
        .find(|e| e.name().is_some_and(|n| n.text() == name))
        .map(|e| {
            e.variants()
                .filter_map(|v| Some(v.name()?.text().to_string()))
                .collect()
        })
}

thread_local! {
    /// The prelude resolved once a thread, and the names it interned into
    /// an interner of its own, at the ids an interner [`interner`] made
    /// holds them.
    static RESOLVED: (NameInterner, Prelude) = {
        let mut names = NameInterner::new();
        let prelude = Prelude::resolve(&mut names);
        (names, prelude)
    };
}

/// An interner for a compile: one holding the prelude's names already, so
/// the compile takes the resolved prelude this thread keeps
/// ([`Prelude::load`]) instead of resolving it again.
pub(crate) fn interner() -> NameInterner {
    RESOLVED.with(|(names, _)| names.clone())
}

impl Prelude {
    /// The prelude resolved against `interner`: the one this thread keeps
    /// when `interner` holds its names at the same ids, as one [`interner`]
    /// made does, else resolved anew, its names interned into `interner`.
    pub(crate) fn load(interner: &mut NameInterner) -> Prelude {
        RESOLVED
            .with(|(names, prelude)| interner.extends(names).then(|| prelude.clone()))
            .unwrap_or_else(|| Prelude::resolve(interner))
    }

    /// Resolves the prelude, interning its names into `interner`.
    fn resolve(interner: &mut NameInterner) -> Prelude {
        let root = PARSED.with(Rc::clone);
        let unit = CompilationUnit::cast(SyntaxNode::new_root(root))
            .expect("a parse root is a compilation unit");
        let module = resolve_standalone(&unit, PRELUDE_MODULE, PRELUDE_MODULE, interner);
        debug_assert!(module.errors.is_empty(), "the prelude does not resolve");
        Prelude { unit, module }
    }

    /// Every type the prelude exports, by name.
    pub(crate) fn types<'a>(
        &'a self,
        interner: &'a NameInterner,
    ) -> impl Iterator<Item = (&'a str, SymbolId)> + 'a {
        self.module
            .table
            .names(Namespace::Type)
            .filter(|(_, symbol)| symbol.exported)
            .filter_map(|(name, symbol)| Some((interner.text(name)?, symbol.id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prelude_parses_and_resolves_cleanly() {
        let mut interner = NameInterner::new();
        let parse = parse(&tokenize(SOURCE), SOURCE);
        assert!(parse.errors.is_empty(), "{:?}", parse.errors);
        let prelude = Prelude::load(&mut interner);
        assert!(
            prelude.module.errors.is_empty(),
            "{:?}",
            prelude.module.errors
        );
        let names: Vec<_> = prelude.types(&interner).map(|(n, _)| n).collect();
        for expected in [
            "Point",
            "PointerEvent",
            "Key",
            "AnimationEnd",
            "SliderChanged",
            "Rect",
            "Insets",
            "WindowMetrics",
            "LocalConstraints",
            "SizeClass",
            "Orientation",
            "KeyboardInset",
            "DisplayFeature",
            "PointerPrecision",
            "InputCapabilities",
            "LayoutDirection",
            "Locale",
            "Environment",
            "ImageAsset",
            "SvgAsset",
            "VideoAsset",
            "ModelAsset",
            "SoundAsset",
            "LookAsset",
            "ImageFit",
        ] {
            assert!(names.contains(&expected), "missing {expected}");
        }
        let types: Vec<_> = prelude.types(&interner).collect();
        assert!(types.contains(&("Environment", environment())));
        assert!(types.contains(&("ImageAsset", image_record())));
        assert!(types.contains(&("SvgAsset", svg_record())));
        assert!(types.contains(&("VideoAsset", video_record())));
        assert!(types.contains(&("ModelAsset", model_record())));
        assert!(types.contains(&("SoundAsset", sound_record())));
        assert!(types.contains(&("LookAsset", look_record())));
    }
}
