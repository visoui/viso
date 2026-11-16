//! The register types a lowered body carries beside its bytecode: each
//! register's HIR type in the runtime's representation.

use viso_behavior::RegTy;

use super::{Lowerer, Reg};
use crate::hir::Ty;
use crate::hir::infer::{TypeEnv, VariantPayload};
use crate::resolve::{LocalSlot, SymbolKind};

/// How deep records and enums expand inside a register type; deeper (and
/// recursive) ones are `Dynamic`.
const DEPTH: u32 = 3;

/// `ty` as a register type, in the representation the lowering gives it.
pub(super) fn reg_ty(env: &dyn TypeEnv, ty: &Ty) -> RegTy {
    of(env, ty, 0)
}

fn of(env: &dyn TypeEnv, ty: &Ty, depth: u32) -> RegTy {
    let nested = |t: &Ty| of(env, t, depth + 1);
    match ty {
        Ty::Bool => RegTy::Bool,
        Ty::I8
        | Ty::I16
        | Ty::I32
        | Ty::I64
        | Ty::U8
        | Ty::U16
        | Ty::U32
        | Ty::U64
        | Ty::Char
        | Ty::Color
        | Ty::InferInt => RegTy::I64,
        Ty::F32 | Ty::F64 | Ty::Duration | Ty::Angle | Ty::Frequency | Ty::InferFloat => RegTy::F64,
        Ty::String => RegTy::Str,
        Ty::Fn(..) => RegTy::Fn,
        // A unit the program makes is `0`, one a native hands back `Nil`.
        Ty::Unit => RegTy::Dynamic,
        Ty::List(item) => RegTy::List(Box::new(nested(item))),
        // A nested option's `Some` is an aggregate boxing its payload, so it
        // holds any value.
        Ty::Option(inner) if !matches!(**inner, Ty::Option(_)) => match nested(inner) {
            RegTy::Option(_) | RegTy::Dynamic => RegTy::Dynamic,
            inner => RegTy::Option(Box::new(inner)),
        },
        Ty::Tuple(items) if depth < DEPTH => RegTy::Record(items.iter().map(nested).collect()),
        Ty::Named(symbol, _) if depth < DEPTH => match env.symbol_kind(*symbol) {
            Some(SymbolKind::Record) => match env.record_fields(*symbol) {
                Some(fields) => RegTy::Record(fields.iter().map(|f| nested(&f.ty)).collect()),
                None => RegTy::Dynamic,
            },
            Some(SymbolKind::Enum) => match env.enum_variants(*symbol) {
                Some(variants)
                    if variants
                        .iter()
                        .all(|v| matches!(v.payload, VariantPayload::Unit)) =>
                {
                    RegTy::I64
                }
                Some(variants) => RegTy::Enum(
                    variants
                        .iter()
                        .map(|v| match &v.payload {
                            VariantPayload::Unit => Box::default(),
                            VariantPayload::Tuple(items) => items.iter().map(nested).collect(),
                            VariantPayload::Record(fields) => {
                                fields.iter().map(|f| nested(&f.ty)).collect()
                            }
                        })
                        .collect(),
                ),
                None => RegTy::Dynamic,
            },
            _ => RegTy::Dynamic,
        },
        _ => RegTy::Dynamic,
    }
}

impl Lowerer<'_, '_> {
    /// Records that `reg` holds the local `slot`.
    pub(super) fn note_local(&mut self, reg: Reg, slot: LocalSlot) {
        let ty = self.cx.local_ty(slot).cloned().unwrap_or(Ty::Unknown);
        self.note(reg, &ty);
    }

    /// Records that `reg` holds values of `ty`; a register given two types
    /// holds any value.
    pub(super) fn note(&mut self, reg: Reg, ty: &Ty) {
        let ty = reg_ty(self.env, ty);
        let types = &mut self.frame().body.types;
        let at = reg.0 as usize;
        if types.len() <= at {
            types.resize(at + 1, None);
        }
        types[at] = match types[at].take() {
            None => Some(ty),
            Some(held) if held == ty => Some(held),
            Some(_) => Some(RegTy::Dynamic),
        };
    }
}
