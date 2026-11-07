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
//! A record derive ([`NativeDerive::record`]) is for records alone, each
//! field of one of its types (`E2201`); the package's records deriving it,
//! in declaration order, are its keys ([`SchemaTy::TypeKey`]) and the
//! module's [`DerivedType`] table.
//!
//! [`SchemaTy::Derived`]: viso_behavior::native::SchemaTy::Derived
//! [`SchemaTy::TypeKey`]: viso_behavior::native::SchemaTy::TypeKey

use std::collections::HashMap;

use viso_behavior::native::{DerivePayload, NativeDerive, Natives};
use viso_behavior::{DerivedField, DerivedType};

use crate::diag::{Diagnostic, Related};
use crate::hir::infer::{TypeEnv, VariantPayload};
use crate::resolve::SymbolId;
use crate::syntax::TextRange;

use super::{Declarations, ModuleEnv, ModuleScope, PackageTypes, Ty};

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

/// The package's records deriving each record derive of `natives`, in
/// declaration order: a record's index is its key.
pub(crate) fn keys(decls: &Declarations, natives: &Natives) -> HashMap<Box<str>, Vec<SymbolId>> {
    natives
        .derives()
        .filter(|d| d.is_record())
        .map(|d| {
            let mut records: Vec<SymbolId> = Vec::new();
            for e in decls.derived.iter().filter(|e| *e.derive == *d.name) {
                if decls.types.records.contains_key(&e.symbol) && !records.contains(&e.symbol) {
                    records.push(e.symbol);
                }
            }
            (d.name.into(), records)
        })
        .collect()
}

/// The module's table of the records deriving record derives, each derive's
/// in key order: a record's path and its fields' types as indices into the
/// derive's.
pub(super) fn table(
    decls: &Declarations,
    natives: &Natives,
    package: &PackageTypes,
) -> Vec<DerivedType> {
    let mut out = Vec::new();
    for d in natives.derives() {
        let (Some(allowed), Some(records)) = (d.fields, decls.derive_keys.get(d.name)) else {
            continue;
        };
        let allowed: Vec<Ty> = allowed
            .iter()
            .map(|t| Ty::from_schema(t, package))
            .collect();
        for symbol in records {
            let Some(decl) = decls.derived.iter().find(|e| e.symbol == *symbol) else {
                continue;
            };
            let name = decls.types.names.get(symbol).map_or("", String::as_str);
            let path = match decl.module.and_then(|m| decls.module_paths.get(m)) {
                Some(module) if !module.is_empty() => format!("{module}::{name}"),
                _ => name.to_owned(),
            };
            let fields = decls
                .types
                .records
                .get(symbol)
                .map_or(&[][..], Vec::as_slice);
            out.push(DerivedType {
                derive: d.name.into(),
                path: path.into(),
                fields: fields
                    .iter()
                    .map(|f| DerivedField {
                        name: f.name.as_str().into(),
                        ty: field_class(d.fields.unwrap_or(&[]), &allowed, &f.ty, &decls.types)
                            .map_or(u8::MAX, |i| i as u8),
                        variants: unit_variants(&f.ty, &decls.types),
                    })
                    .collect(),
            });
        }
    }
    out
}

/// The variants' names of `ty` when it is an enum whose variants carry
/// nothing, in order; empty otherwise.
fn unit_variants(ty: &Ty, types: &crate::hir::infer::TypeSchemas) -> Box<[viso_behavior::Text]> {
    let Ty::Named(symbol, args) = ty else {
        return Box::new([]);
    };
    match types.enums.get(symbol) {
        Some(v)
            if args.is_empty()
                && v.iter()
                    .all(|v| matches!(v.payload, crate::hir::infer::VariantPayload::Unit)) =>
        {
            v.iter().map(|v| v.name.as_str().into()).collect()
        }
        _ => Box::new([]),
    }
}

/// The index among a record derive's field types (`schema`, as types
/// `allowed`) of the class a field of type `ty` falls in: its own type, or
/// [`SchemaTy::UnitEnum`] for an enum of the package whose variants carry
/// nothing.
///
/// [`SchemaTy::UnitEnum`]: viso_behavior::native::SchemaTy::UnitEnum
fn field_class(
    schema: &[viso_behavior::native::SchemaTy],
    allowed: &[Ty],
    ty: &Ty,
    types: &crate::hir::infer::TypeSchemas,
) -> Option<usize> {
    use viso_behavior::native::SchemaTy;
    let unit_enum = || match ty {
        Ty::Named(symbol, args) if args.is_empty() => types.enums.get(symbol).is_some_and(|v| {
            v.iter()
                .all(|v| matches!(v.payload, crate::hir::infer::VariantPayload::Unit))
        }),
        _ => false,
    };
    schema
        .iter()
        .zip(allowed)
        .position(|(class, allowed)| match class {
            SchemaTy::UnitEnum => unit_enum(),
            _ => allowed == ty,
        })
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
    let record = env.record_fields(symbol);
    match (derive.fields, record) {
        (Some(allowed), Some(fields)) => {
            check_record_fields(name, allowed, fields, at, env, diagnostics);
            return;
        }
        (Some(_), None) => {
            diagnostics.push(Diagnostic::error(
                "E2201",
                at,
                format!("`{name}` derives for records, not enums"),
            ));
            return;
        }
        (None, Some(_)) => {
            diagnostics.push(Diagnostic::error(
                "E2201",
                at,
                format!("`{name}` derives for enums, not records"),
            ));
            return;
        }
        (None, None) => {}
    }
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

/// Checks each field of a record deriving the record derive `name` has one
/// of the types `allowed` (`E2201`).
fn check_record_fields(
    name: &str,
    allowed: &[viso_behavior::native::SchemaTy],
    fields: &[crate::hir::infer::FieldInfo],
    at: TextRange,
    env: &ModuleEnv<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let package = env.package_types();
    let allowed_tys: Vec<Ty> = allowed
        .iter()
        .map(|t| Ty::from_schema(t, &package))
        .collect();
    for field in fields {
        // An unresolved type is no component's either: the runtime lays
        // out every field it binds.
        if field_class(allowed, &allowed_tys, &field.ty, &env.decls.types).is_some() {
            continue;
        }
        let names: Vec<String> = allowed.iter().map(ToString::to_string).collect();
        let mut diagnostic = Diagnostic::error(
            "E2201",
            at,
            format!(
                "`{name}` derives for records whose fields are {}; `{}` is not",
                names.join(", "),
                field.name
            ),
        );
        diagnostic
            .related
            .push(Related::new(field.declared_at, "this field"));
        diagnostics.push(diagnostic);
    }
}
