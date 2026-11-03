//! Library derives: an enum naming a derive a native library declares
//! ([`NativeDerive`]) is held to its rules, and the package's enum deriving
//! it is the type a [`SchemaTy::Derived`] of it stands for, its fallback
//! (or `()`) when the package derives none.
//!
//! The rules: a derive one enum of a package takes at most is `E2202` on
//! a second; its enum has at most its variant cap (`E2201`); and its
//! variants carry no payload (`E2201`), or, for a plain-data derive, numbers,
//! `Bool`s, `Char`s, unit variants, and records and tuples of them, at most
//! its token cap a value (`E2201`).
//!
//! [`SchemaTy::Derived`]: viso_behavior::native::SchemaTy::Derived

use std::collections::HashMap;

use viso_behavior::native::{DerivePayload, NativeDerive, Natives};

use crate::diag::{Diagnostic, Related};
use crate::hir::infer::{TypeEnv, VariantPayload};
use crate::resolve::SymbolId;
use crate::syntax::TextRange;

use super::{Declarations, ModuleEnv, ModuleScope, Ty};

/// One enum of the package deriving a library derive.
pub(super) struct DerivedDecl {
    /// The derive's name.
    derive: Box<str>,
    symbol: SymbolId,
    /// The module declaring it.
    module: Option<usize>,
    /// The derive's name in the `@derive`.
    at: TextRange,
}

/// Records `symbol`, whose `@derive` names the library derive `derive` at
/// `at`.
pub(super) fn collect(
    derive: &str,
    symbol: SymbolId,
    at: TextRange,
    scope: &ModuleScope,
    decls: &mut Declarations,
) {
    decls.derived.push(DerivedDecl {
        derive: derive.into(),
        symbol,
        module: scope.home,
        at,
    });
}

/// The type each library derive of `natives` stands for in the package: its
/// first deriving enum, or the derive's fallback, or `()`.
pub(crate) fn types(decls: &Declarations, natives: &Natives) -> HashMap<Box<str>, Ty> {
    natives
        .derives()
        .map(|d| {
            let ty = match decls.derived.iter().find(|e| *e.derive == *d.name) {
                Some(e) => Ty::named(e.symbol),
                None => fallback(d),
            };
            (d.name.into(), ty)
        })
        .collect()
}

/// The type `derive` stands for in a package deriving none.
pub(crate) fn fallback(derive: &NativeDerive) -> Ty {
    derive.fallback.map_or(Ty::Unit, |path| {
        Ty::named(crate::resolve::native_enum(path))
    })
}

/// Checks `symbol`'s `derive`, named at `at`, against the derive's rules.
pub(super) fn check(
    derive: &NativeDerive,
    symbol: SymbolId,
    at: TextRange,
    env: &ModuleEnv<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let name = derive.name;
    if derive.single {
        let mut deriving = env.decls.derived.iter().filter(|e| *e.derive == *name);
        let first = deriving.next();
        if let Some(first) = first
            && (first.symbol, first.at) != (symbol, at)
        {
            let mut diagnostic = Diagnostic::error(
                "E2202",
                at,
                format!("the package already derives `{name}`: one enum of a package takes it"),
            );
            let this = env.decls.derived.iter().find(|e| e.at == at);
            if this.is_some_and(|e| e.module == first.module) {
                diagnostic.related.push(Related::new(
                    first.at,
                    format!("the enum derives `{name}` here"),
                ));
            }
            diagnostics.push(diagnostic);
            return;
        }
    }
    let variants = env.enum_variants(symbol).unwrap_or_default();
    if let Some(max) = derive.max_variants
        && variants.len() > usize::from(max)
    {
        diagnostics.push(Diagnostic::error(
            "E2201",
            at,
            format!(
                "`{name}` derives for at most {max} variants; this enum has {}",
                variants.len()
            ),
        ));
    }
    match derive.payload {
        DerivePayload::Unit => {
            if let Some(variant) = variants.iter().find(|v| v.payload != VariantPayload::Unit) {
                let mut diagnostic = Diagnostic::error(
                    "E2201",
                    at,
                    format!("`{name}` derives only for an enum whose variants carry no payload"),
                );
                diagnostic.related.push(Related::new(
                    variant.declared_at,
                    "this variant carries a payload",
                ));
                diagnostics.push(diagnostic);
            }
        }
        DerivePayload::Plain(cap) => {
            for variant in variants {
                let tokens = match &variant.payload {
                    VariantPayload::Unit => Some(1),
                    VariantPayload::Tuple(tys) => tys
                        .iter()
                        .try_fold(1, |n, ty| Some(n + tokens(ty, env, 0)?)),
                    VariantPayload::Record(fields) => fields
                        .iter()
                        .try_fold(1, |n, f| Some(n + tokens(&f.ty, env, 0)?)),
                };
                let problem = match tokens {
                    None => format!(
                        "`{}` carries data that is not plain: a `{name}` value is copied as it \
                         is, so it holds numbers, `Bool`s, `Char`s, unit variants and records \
                         or tuples of them",
                        variant.name
                    ),
                    Some(n) if n > usize::from(cap) => format!(
                        "`{}` carries {n} values; a `{name}` value holds at most {cap}, \
                         counting each record, tuple and the variant itself",
                        variant.name
                    ),
                    Some(_) => continue,
                };
                let mut diagnostic = Diagnostic::error("E2201", at, problem);
                diagnostic
                    .related
                    .push(Related::new(variant.declared_at, "this variant"));
                diagnostics.push(diagnostic);
            }
        }
    }
}

/// The tokens a value of `ty` flattens into, `None` when it is not plain.
fn tokens(ty: &Ty, env: &ModuleEnv<'_>, depth: u32) -> Option<usize> {
    if depth > 8 {
        return None;
    }
    match ty {
        Ty::Bool
        | Ty::I8
        | Ty::I16
        | Ty::I32
        | Ty::I64
        | Ty::U8
        | Ty::U16
        | Ty::U32
        | Ty::U64
        | Ty::F32
        | Ty::F64
        | Ty::Char
        | Ty::Unit
        | Ty::Color
        | Ty::Dp
        | Ty::Px
        | Ty::Sp
        | Ty::Duration
        | Ty::Angle
        | Ty::Frequency => Some(1),
        Ty::Tuple(tys) => tys
            .iter()
            .try_fold(1, |n, ty| Some(n + tokens(ty, env, depth + 1)?)),
        Ty::Named(symbol, ..) => {
            if let Some(fields) = env.record_fields(*symbol) {
                return fields
                    .iter()
                    .try_fold(1, |n, f| Some(n + tokens(&f.ty, env, depth + 1)?));
            }
            let variants = env.enum_variants(*symbol)?;
            variants
                .iter()
                .all(|v| v.payload == VariantPayload::Unit)
                .then_some(1)
        }
        _ => None,
    }
}
