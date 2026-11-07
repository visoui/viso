//! Compile-time evaluation of constants: literals, negated numbers, schema
//! and unit enum variants, other constants of the module, and calls to
//! `@const` natives, run while compiling where the natives are linked.
//!
//! An `InputMap` must evaluate ([`ConstEval::strict`]: what is not constant
//! is `E2501`). Any other constant whose value is a native object is
//! evaluated when it can be ([`ConstEval::lenient`]), so a native rejecting
//! its arguments — a scene naming one key twice — is `E2112` at the call,
//! not a fault when the game starts; what it cannot evaluate, or natives
//! read from a schema and not linked, it leaves to the VM.

use std::cell::RefCell;
use std::collections::HashMap;

use viso_behavior::Value;
use viso_behavior::native::{NativeCx, Services};

use crate::ast::{AstNode, CallExpr, ConstDecl, Expr, FieldExpr, PathExpr};
use crate::behavior::ir::Const;
use crate::diag::{Diagnostic, Severity};
use crate::hir::infer::body::emit_args;
use crate::hir::infer::{InferCx, TypeEnv, VariantPayload, parse_float_literal, parse_int_literal};
use crate::resolve::{Resolution, ResolvedRef, SymbolId};
use crate::syntax::{SyntaxKind, SyntaxNode};

use super::{ModuleEnv, Ty};

/// How deep constants may name constants.
const DEPTH: u32 = 16;

/// The module's constants, by symbol.
pub(super) type Consts = HashMap<SymbolId, ConstDecl>;

/// The values of the module's constants evaluated so far, `None` for those
/// that do not evaluate: each constant is evaluated once a module however
/// many constants name it.
pub(super) type Evaluated = RefCell<HashMap<SymbolId, Option<Value>>>;

/// A compile-time evaluator of the constant subset.
pub(super) struct ConstEval<'c, 'e> {
    cx: &'c InferCx<'c>,
    env: &'c ModuleEnv<'e>,
    services: &'c mut Services,
    pub(super) diagnostics: Vec<Diagnostic>,
    /// What is not constant is an error; else evaluation just stops.
    strict: bool,
    /// The constants a name may read, the references resolving them, and
    /// their values evaluated so far.
    consts: Option<(&'c Consts, &'c [ResolvedRef], &'c Evaluated)>,
    depth: u32,
    /// Whether a constant was too deep to evaluate: what failed for that
    /// alone is not kept.
    too_deep: bool,
}

impl<'c, 'e> ConstEval<'c, 'e> {
    /// An evaluator for which what is not constant is `E2501`.
    pub(super) fn strict(
        cx: &'c InferCx<'c>,
        env: &'c ModuleEnv<'e>,
        services: &'c mut Services,
    ) -> ConstEval<'c, 'e> {
        ConstEval {
            cx,
            env,
            services,
            diagnostics: Vec::new(),
            strict: true,
            consts: None,
            depth: 0,
            too_deep: false,
        }
    }

    /// An evaluator that stops, saying nothing, at what is not constant,
    /// reading the module's `consts`.
    pub(super) fn lenient(
        cx: &'c InferCx<'c>,
        env: &'c ModuleEnv<'e>,
        services: &'c mut Services,
        consts: &'c Consts,
        refs: &'c [ResolvedRef],
        evaluated: &'c Evaluated,
    ) -> ConstEval<'c, 'e> {
        ConstEval {
            cx,
            env,
            services,
            diagnostics: Vec::new(),
            strict: false,
            consts: Some((consts, refs, evaluated)),
            depth: 0,
            too_deep: false,
        }
    }

    fn fail(&mut self, at: &SyntaxNode, message: impl Into<String>) -> Option<Value> {
        if !self.strict {
            return None;
        }
        let mut diagnostic = Diagnostic::error("E2501", at.text_range(), message);
        diagnostic.notes.push(
            "a constant is evaluated while compiling: literals, enum variants and `@const` \
             natives"
                .to_owned(),
        );
        self.diagnostics.push(diagnostic);
        None
    }

    pub(super) fn expr(&mut self, expr: &Expr) -> Option<Value> {
        let node = expr.syntax();
        match node.kind() {
            SyntaxKind::ParenExpr => {
                let inner = node.children().into_iter().find_map(Expr::cast)?;
                self.expr(&inner)
            }
            SyntaxKind::LiteralExpr => self.literal(node),
            SyntaxKind::UnaryExpr => {
                let negated = node
                    .children_with_tokens()
                    .into_iter()
                    .filter_map(|e| e.as_token().cloned())
                    .any(|t| t.kind() == SyntaxKind::Minus);
                let operand = node.children().into_iter().find_map(Expr::cast);
                let Some(operand) = operand.filter(|_| negated) else {
                    return self.fail(node, "this operator is not evaluated at compile time");
                };
                match self.expr(&operand)? {
                    Value::Int(v) => Some(Value::Int(v.checked_neg()?)),
                    Value::Float(v) => Some(Value::Float(-v)),
                    _ => self.fail(node, "only a number is negated at compile time"),
                }
            }
            SyntaxKind::PathExpr => self.path(node),
            SyntaxKind::CallExpr => self.call(node),
            _ => self.fail(node, "this expression is not evaluated at compile time"),
        }
    }

    fn literal(&mut self, node: &SyntaxNode) -> Option<Value> {
        let token = node
            .children_with_tokens()
            .into_iter()
            .filter_map(|e| e.as_token().cloned())
            .find(|t| !t.kind().is_trivia())?;
        let float = Expr::cast(node.clone())
            .and_then(|e| self.cx.type_of(&e).cloned())
            .is_some_and(|ty| matches!(ty, Ty::F32 | Ty::F64 | Ty::InferFloat));
        let text = token.text();
        match token.kind() {
            SyntaxKind::IntLiteral => {
                let v = parse_int_literal(&text)?;
                Some(if float {
                    Value::Float(v as f64)
                } else {
                    Value::Int(i64::try_from(v).ok()?)
                })
            }
            SyntaxKind::FloatLiteral => Some(Value::Float(parse_float_literal(&text)?)),
            // `0.5f32`, `2i32`; a dimensional literal (`4px`) in its base unit.
            SyntaxKind::UnitLiteral => match crate::behavior::lower::unit_literal(&text)? {
                Const::Int(v) => Some(Value::Int(i64::try_from(v).ok()?)),
                Const::Float(v) => Some(Value::Float(v)),
                _ => None,
            },
            SyntaxKind::TrueKw => Some(Value::bool(true)),
            SyntaxKind::StringLiteral | SyntaxKind::RawStringLiteral => {
                let expr = Expr::cast(node.clone())?;
                let (body, raw) = crate::hir::infer::interpolation::string_literal(&expr)?;
                let text = if raw {
                    body
                } else {
                    crate::hir::infer::pattern::unescape(&body)?
                };
                Some(Value::str(text))
            }
            SyntaxKind::FalseKw => Some(Value::bool(false)),
            _ => self.fail(node, "this literal is not evaluated at compile time"),
        }
    }

    fn path(&mut self, node: &SyntaxNode) -> Option<Value> {
        let path = PathExpr::cast(node.clone())?;
        let segments: Vec<_> = path.segments().collect();
        let head = segments.first()?;
        match self.cx.resolution_at(head.text_range()) {
            Some(Resolution::Symbol(symbol)) if segments.len() == 1 => self.constant(node, symbol),
            Some(Resolution::Symbol(owner)) if segments.len() == 2 => {
                let name = segments[1].text();
                let variants = self.env.enum_variants(owner).unwrap_or_default();
                match variants.iter().position(|v| v.name == name) {
                    Some(i) if variants[i].payload == VariantPayload::Unit => {
                        Some(Value::Int(i as i64))
                    }
                    _ => self.fail(node, "only a variant without a payload is a constant here"),
                }
            }
            _ => self.fail(node, "this name is not evaluated at compile time"),
        }
    }

    fn call(&mut self, node: &SyntaxNode) -> Option<Value> {
        let call = CallExpr::cast(node.clone())?;
        let Some(native) = self.cx.native_call(node.text_range()) else {
            return self.fail(node, "only a `@const` native is called at compile time");
        };
        let entry = self.env.natives.function_by_id(native.id)?;
        if !entry.function.constant {
            let name = entry.path.rsplit("::").next().unwrap_or(&entry.path);
            return self.fail(node, format!("`{name}` is not `@const`"));
        }
        let mut values = Vec::new();
        if native.receiver {
            let receiver = call
                .callee()
                .and_then(|c| FieldExpr::cast(c.syntax().clone()))
                .and_then(|f| f.receiver())?;
            values.push(self.expr(&receiver)?);
        }
        for (label, arg) in emit_args(node) {
            if label.is_some() {
                return self.fail(node, "a `@const` native takes no named arguments");
            }
            values.push(self.expr(&arg)?);
        }
        let mut cx = NativeCx::new(self.services);
        match (entry.function.call)(&mut cx, &values) {
            Ok(value) => Some(value),
            // Natives read from a schema: the VM evaluates it.
            Err(error) if error.message == viso_behavior::native::schema::UNLINKED => None,
            Err(error) => {
                let name = entry.path.rsplit("::").next().unwrap_or(&entry.path);
                self.diagnostics.push(Diagnostic::error(
                    "E2112",
                    node.text_range(),
                    format!("`{name}` rejects its arguments: {error}"),
                ));
                None
            }
        }
    }

    /// The value of constant `symbol`, evaluated over its own types; `None`
    /// when it cannot be, or reports its own error.
    fn constant(&mut self, at: &SyntaxNode, symbol: SymbolId) -> Option<Value> {
        let Some((consts, refs, evaluated)) = self.consts else {
            return self.fail(at, "this name is not evaluated at compile time");
        };
        if let Some(value) = evaluated.borrow().get(&symbol) {
            return value.clone();
        }
        let decl = consts.get(&symbol)?;
        let value = decl.value()?;
        if self.depth >= DEPTH {
            self.too_deep = true;
            return None;
        }
        let mut cx = InferCx::new(refs, self.env);
        let want = self.env.annotation_of(decl.syntax());
        let ty = if want.has_unknown() {
            cx.infer_expr(&value, None)
        } else {
            cx.infer_promoted(&value, &want)
        };
        if ty.has_unknown()
            || cx
                .diagnostics()
                .iter()
                .any(|d| d.severity == Severity::Error)
        {
            evaluated.borrow_mut().insert(symbol, None);
            return None;
        }
        let mut inner = ConstEval {
            cx: &cx,
            env: self.env,
            services: &mut *self.services,
            diagnostics: Vec::new(),
            strict: false,
            consts: self.consts,
            depth: self.depth + 1,
            too_deep: false,
        };
        let value = inner.expr(&value);
        // A constant that fails reports it where it is declared.
        let value = inner.diagnostics.is_empty().then_some(value).flatten();
        if inner.too_deep {
            self.too_deep = true;
        } else {
            evaluated.borrow_mut().insert(symbol, value.clone());
        }
        value
    }
}

/// Evaluates `decl` when its value is a native object other than an
/// `InputMap` (which [`lower_map`](super::input::lower_map) evaluates),
/// reporting a native that rejects its arguments.
pub(super) fn check_native_const(
    decl: &ConstDecl,
    refs: &[ResolvedRef],
    env: &ModuleEnv<'_>,
    consts: &Consts,
    evaluated: &Evaluated,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let Some(value) = decl.value() else {
        return;
    };
    let want = env.annotation_of(decl.syntax());
    let mut cx = InferCx::new(refs, env);
    let ty = if want.has_unknown() {
        cx.infer_expr(&value, None)
    } else {
        cx.infer_promoted(&value, &want)
    };
    let Ty::Native(id, _) = ty else {
        return;
    };
    if id == super::input::input_map() {
        return;
    }
    if cx
        .diagnostics()
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return;
    }
    let mut services = Services::default();
    let mut eval = ConstEval::lenient(&cx, env, &mut services, consts, refs, evaluated);
    eval.expr(&value);
    diagnostics.extend(eval.diagnostics);
}
