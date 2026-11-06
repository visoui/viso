//! Native calls: `text::upper(s)`, `Stopwatch::start()` and `watch.elapsed_ms()`,
//! typed against the registered native schema. Each call bound to a native is
//! recorded, so effect checking, capability inference and lowering see the
//! function it calls without resolving it again.
//!
//! A tick duration parameter ([`SchemaTy::Ticks`]) takes a compile-time
//! constant `Duration`, converted here to whole ticks of the game's fixed
//! step, rounding up.

use viso_behavior::native::{NativeEntry, NativeId, SchemaTy};

use super::{
    InferCx, binary_op_kind, child_exprs, compatible, in_base_unit, parse_float_literal,
    parse_int_literal, split_unit_literal,
};
use crate::ast::{AstNode, Expr, FieldExpr};
use crate::diag::Diagnostic;
use crate::hir::ty::Ty;
use crate::resolve::SymbolId;
use crate::resolve::suggest::{Candidate, attach, nearest};
use crate::syntax::{SyntaxKind, SyntaxNode, TextRange};

/// A call bound to a native function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeCall {
    /// The function or method.
    pub id: NativeId,
    /// Whether the callee is `receiver.method`, the receiver passing as the
    /// first argument.
    pub receiver: bool,
}

impl<'a> InferCx<'a> {
    /// A native function's parameter and return types.
    fn signature(&self, entry: &NativeEntry) -> (Vec<Ty>, Ty) {
        self.signature_in(entry, &[])
    }

    /// A native method's parameter and return types on a receiver of the type
    /// arguments `args`, which its type parameters stand for.
    fn signature_in(&self, entry: &NativeEntry, args: &[Ty]) -> (Vec<Ty>, Ty) {
        let package = self.env.package_types();
        let params = entry
            .function
            .params
            .iter()
            .map(|p| Ty::from_schema_in(&p.ty, &package, args))
            .collect();
        (
            params,
            Ty::from_schema_in(&entry.function.ret, &package, args),
        )
    }

    /// The native a call through a path naming `id` calls (a function, or a
    /// handle method called with its receiver first), recording the call. A
    /// handle type is not callable.
    pub(super) fn native_path_call(
        &mut self,
        id: NativeId,
        node: &SyntaxNode,
        callee: TextRange,
    ) -> Option<&'a NativeEntry> {
        let natives = self.env.natives()?;
        let Some(entry) = natives.function_by_id(id) else {
            let name = natives.ty_by_id(id).map_or("", |t| &*t.path);
            self.diagnostics.push(Diagnostic::error(
                "E2103",
                callee,
                format!("the native type `{name}` is not callable; call one of its functions"),
            ));
            return None;
        };
        self.record_native(node.text_range(), id, false);
        Some(entry)
    }

    /// Types the arguments and the result of a recorded call to `entry` (a
    /// method on a receiver of the type arguments `targs` when `receiver`,
    /// `args` following it). A generic native's type arguments are solved
    /// from `::<..>`, the expected type and the arguments, each a record
    /// deriving its parameter's bound (`E2201`), and their keys recorded; a
    /// non-generic one takes no `::<..>` (`E2103`).
    pub(super) fn native_apply(
        &mut self,
        entry: &'a NativeEntry,
        targs: &[Ty],
        receiver: bool,
        args: &[Expr],
        expected: Option<&Ty>,
        node: &SyntaxNode,
    ) -> Ty {
        let function = entry.function;
        let explicit = self.explicit_args(node);
        let name = entry.path.rsplit("::").next().unwrap_or(&entry.path);
        if function.generics.is_empty() {
            if !explicit.is_empty() {
                self.diagnostics.push(Diagnostic::error(
                    "E2103",
                    node.text_range(),
                    format!("`{name}` takes no type arguments"),
                ));
            }
            let (mut params, ret) = self.signature_in(entry, targs);
            if receiver {
                params.remove(0);
            }
            let ty = self.apply_signature(args, (params, ret), expected, node);
            self.native_ticks(entry.id, args, receiver);
            return ty;
        }
        let open: Vec<SymbolId> = (0..function.generics.len())
            .map(|i| crate::resolve::native_type_param(&entry.path, i))
            .collect();
        for (p, g) in open.iter().zip(function.generics) {
            self.native_params.insert(*p, g.name);
        }
        let generics: Vec<Ty> = open.iter().map(|p| Ty::Param(*p)).collect();
        let package = self.env.package_types();
        let mut params: Vec<Ty> = function
            .written_params()
            .map(|p| Ty::from_schema_generic(&p.ty, &package, targs, &generics))
            .collect();
        if receiver && !params.is_empty() {
            params.remove(0);
        }
        let ret = Ty::from_schema_generic(&function.ret, &package, targs, &generics);
        let range = node.text_range();
        let mut solved = Vec::new();
        let (ret, solved) = self.solve(
            &open,
            &mut solved,
            explicit,
            (params, ret),
            None,
            args,
            expected,
            range,
        );
        let mut keys = Vec::with_capacity(open.len());
        for (p, g) in open.iter().zip(function.generics) {
            let ty = solved
                .iter()
                .find(|(q, _)| q == p)
                .map_or(Ty::Unknown, |(_, t)| self.normalized(t));
            let one = |cx: &Self, t: &Ty| match t {
                Ty::Named(symbol, args) if args.is_empty() => cx.env.derive_key(g.bound, *symbol),
                _ => None,
            };
            let key = if g.tuple {
                // A set: a record or a tuple of distinct ones, packed.
                let items: Vec<&Ty> = match &ty {
                    Ty::Tuple(items) => items.iter().collect(),
                    other => vec![other],
                };
                let set: Option<Vec<usize>> = items.iter().map(|t| one(self, t)).collect();
                match set {
                    Some(set) => {
                        let twice = set
                            .iter()
                            .enumerate()
                            .find(|(i, k)| set[..*i].contains(k))
                            .map(|(i, _)| items[i]);
                        if let Some(t) = twice {
                            self.diagnostics.push(Diagnostic::error(
                                "E2201",
                                range,
                                format!(
                                    "`{}` names `{}` twice",
                                    self.describe(&ty),
                                    self.describe(t)
                                ),
                            ));
                            keys.push(-1);
                            continue;
                        }
                        match viso_behavior::native::TypeKeys::<0>::pack(&set) {
                            Some(bits) => Some(bits as i64),
                            None => {
                                let mut diagnostic = Diagnostic::error(
                                    "E2201",
                                    range,
                                    format!("`{}` is more than `{name}` takes", self.describe(&ty)),
                                );
                                diagnostic.notes.push(format!(
                                    "`{name}` takes at most {} records, each among the package's first {} deriving `{}`",
                                    viso_behavior::native::MAX_SET,
                                    viso_behavior::native::TypeKeys::<0>::LIMIT,
                                    g.bound
                                ));
                                self.diagnostics.push(diagnostic);
                                keys.push(-1);
                                continue;
                            }
                        }
                    }
                    None => None,
                }
            } else {
                one(self, &ty).map(|key| i64::try_from(key).unwrap_or(i64::MAX))
            };
            match key {
                Some(key) => keys.push(key),
                None if ty.has_unknown() => keys.push(-1),
                None => {
                    let bound = g.bound;
                    let mut diagnostic = Diagnostic::error(
                        "E2201",
                        range,
                        format!("`{}` does not derive `{bound}`", self.describe(&ty)),
                    );
                    diagnostic.notes.push(if g.tuple {
                        format!(
                            "`{name}` takes a record of the package declared with `@derive({bound})`, or a tuple of them"
                        )
                    } else {
                        format!(
                            "`{name}` takes a record of the package declared with `@derive({bound})`"
                        )
                    });
                    self.diagnostics.push(diagnostic);
                    keys.push(-1);
                }
            }
        }
        self.type_keys.insert(range, keys);
        self.native_ticks(entry.id, args, receiver);
        if ret == Ty::Unknown {
            return ret;
        }
        self.check_against(ret, expected, node)
    }

    /// What a `for` over a native handle of type `ty` walks: the method of
    /// its type a loop calls for the list, and the list's element.
    pub(crate) fn native_iteration(&self, ty: &Ty) -> Option<(&'a NativeEntry, Ty)> {
        let Ty::Native(id, targs) = ty else {
            return None;
        };
        let natives = self.env.natives()?;
        let t = natives.ty_by_id(*id)?;
        let method = t.ty.iter?;
        let entry = natives.function(&format!("{}::{method}", t.path))?;
        match self.signature_in(entry, targs).1 {
            Ty::List(element) => Some((entry, *element)),
            _ => None,
        }
    }

    /// The keys of the type arguments of the generic native call at `range`.
    pub(crate) fn type_keys_at(&self, range: TextRange) -> Option<&[i64]> {
        self.type_keys.get(&range).map(Vec::as_slice)
    }

    /// Types `receiver.method(args)` on a native handle type `ty`: the method's
    /// parameters after its receiver, recording the call. A name the type does
    /// not declare as a method is `E2001`, with the nearest method names of
    /// the type, those returning the expected type when any is near.
    pub(super) fn native_method_call(
        &mut self,
        ty: NativeId,
        targs: &[Ty],
        callee: &SyntaxNode,
        args: &[Expr],
        expected: Option<&Ty>,
        node: &SyntaxNode,
    ) -> Ty {
        let Some(natives) = self.env.natives() else {
            return Ty::Unknown;
        };
        let Some(name) = FieldExpr::cast(callee.clone()).and_then(|f| f.field()) else {
            return Ty::Unknown;
        };
        let text = name.text();
        match natives.method(ty, &text).filter(|m| m.is_method(natives)) {
            Some(entry) if entry.function.property => {
                let short = self.native_type_name(ty);
                self.diagnostics.push(Diagnostic::error(
                    "E2103",
                    name.text_range(),
                    format!("`{short}.{text}` is a property: read it without `()`"),
                ));
                for arg in args {
                    let _ = self.infer_expr(arg, None);
                }
                Ty::Unknown
            }
            Some(entry) => {
                self.record_native(node.text_range(), entry.id, true);
                self.native_apply(entry, targs, true, args, expected, node)
            }
            None => {
                let owner = natives.ty_by_id(ty);
                let path = owner.map_or("", |t| &*t.path);
                let short = path.rsplit("::").next().unwrap_or(path);
                let mut diagnostic = Diagnostic::error(
                    "E2001",
                    name.text_range(),
                    format!("`{short}` has no method `{text}`"),
                );
                let methods: Vec<(&str, Ty)> = owner
                    .into_iter()
                    .flat_map(|t| t.ty.methods.iter())
                    .filter_map(|m| {
                        let entry = natives.method(ty, m.name)?;
                        entry
                            .is_method(natives)
                            .then(|| (m.name, self.signature(entry).1))
                    })
                    .collect();
                let fits = |ret: &Ty| {
                    expected.is_some_and(|want| {
                        *want != Ty::Unknown && (compatible(want, ret) || ret.widens_to(want))
                    })
                };
                let candidate = |&(name, _): &(&'static str, Ty)| Candidate {
                    name,
                    declared_at: None,
                };
                let mut suggestions =
                    nearest(&text, methods.iter().filter(|m| fits(&m.1)).map(candidate));
                if suggestions.is_empty() {
                    suggestions = nearest(&text, methods.iter().map(candidate));
                }
                attach(&mut diagnostic, name.text_range(), &suggestions);
                self.diagnostics.push(diagnostic);
                for arg in args {
                    let _ = self.infer_expr(arg, None);
                }
                Ty::Unknown
            }
        }
    }

    /// Types `receiver.name` on a native type `ty`: a record's field, or a
    /// property's value, recording the call. Any other name is `E2001`, with
    /// the nearest field and property names.
    pub(super) fn native_property(
        &mut self,
        ty: NativeId,
        name: &crate::syntax::SyntaxToken,
        node: &SyntaxNode,
    ) -> Ty {
        let Some(natives) = self.env.natives() else {
            return Ty::Unknown;
        };
        let text = name.text();
        let record = natives.ty_by_id(ty).map(|t| t.ty);
        if let Some(field) = record.and_then(|t| t.fields.iter().find(|f| f.name == text)) {
            return Ty::from_schema(&field.ty, &self.env.package_types());
        }
        let property = natives
            .method(ty, &text)
            .filter(|m| m.function.property && m.is_method(natives));
        if let Some(entry) = property {
            let id = entry.id;
            let (_, ret) = self.signature(entry);
            self.record_native(node.text_range(), id, true);
            return ret;
        }
        let short = self.native_type_name(ty);
        let mut diagnostic = Diagnostic::error(
            "E2001",
            name.text_range(),
            format!("`{short}` has no property `{text}`"),
        );
        let properties = record
            .into_iter()
            .flat_map(|t| {
                let fields = t.fields.iter().map(|f| f.name);
                fields.chain(t.methods.iter().filter(|m| m.property).map(|m| m.name))
            })
            .map(|name| Candidate {
                name,
                declared_at: None,
            });
        let suggestions = nearest(&text, properties);
        attach(&mut diagnostic, name.text_range(), &suggestions);
        self.diagnostics.push(diagnostic);
        Ty::Unknown
    }

    /// A path naming a native used as a value, not called: `E2103`.
    pub(super) fn native_value(&mut self, id: NativeId, at: TextRange) -> Ty {
        let path = self.env.natives().and_then(|n| {
            n.function_by_id(id)
                .map(|f| f.path.to_string())
                .or_else(|| n.ty_by_id(id).map(|t| t.path.to_string()))
        });
        let path = path.unwrap_or_default();
        self.diagnostics.push(Diagnostic::error(
            "E2103",
            at,
            format!("the native `{path}` is not a value; call it"),
        ));
        Ty::Unknown
    }

    pub(super) fn record_native(&mut self, call: TextRange, id: NativeId, receiver: bool) {
        self.native_calls.insert(call, NativeCall { id, receiver });
        self.env.record_native(call, id);
    }

    /// Converts each tick duration argument of a call to native `id` to whole
    /// ticks: `E2501` unless it is a constant, `E2112` if it is negative or
    /// too long. `args` follow the receiver of a method call.
    pub(super) fn native_ticks(&mut self, id: NativeId, args: &[Expr], receiver: bool) {
        let Some(entry) = self.env.natives().and_then(|n| n.function_by_id(id)) else {
            return;
        };
        let function = entry.function;
        let name = entry.path.rsplit("::").next().unwrap_or(&entry.path);
        let rate = self.env.tick_rate();
        let skip = usize::from(receiver);
        for (param, arg) in function.written_params().skip(skip).zip(args) {
            if param.ty != SchemaTy::Ticks {
                continue;
            }
            let at = arg.syntax().text_range();
            let Some(seconds) = const_seconds(arg) else {
                let mut diagnostic = Diagnostic::error(
                    "E2501",
                    at,
                    format!("`{name}` takes `{}` as a compile-time duration", param.name),
                );
                diagnostic.notes.push(format!(
                    "write a duration literal or arithmetic on them, such as `250ms`; it \
                     becomes whole ticks of the {rate} Hz fixed step"
                ));
                self.diagnostics.push(diagnostic);
                continue;
            };
            match to_ticks(seconds, rate) {
                Some(ticks) => {
                    self.ticks.insert(at, ticks);
                }
                None => self.diagnostics.push(Diagnostic::error(
                    "E2112",
                    at,
                    format!(
                        "`{name}` rejects its arguments: `{}` is not a duration of 0 or \
                         more ticks that fits `I64`",
                        param.name
                    ),
                )),
            }
        }
    }

    /// The whole ticks the tick duration argument at `range` converts to.
    pub(crate) fn ticks_at(&self, range: TextRange) -> Option<i64> {
        self.ticks.get(&range).copied()
    }

    /// The native function the call at `range` is bound to.
    pub(crate) fn native_call(&self, range: TextRange) -> Option<NativeCall> {
        self.native_calls.get(&range).copied()
    }

    /// The name a native handle type is spelled with, for diagnostics.
    pub(super) fn native_type_name(&self, id: NativeId) -> String {
        self.env.natives().and_then(|n| n.ty_by_id(id)).map_or_else(
            || "<native>".to_string(),
            |t| t.path.rsplit("::").next().unwrap_or(&t.path).to_string(),
        )
    }
}

/// The seconds a constant `Duration` expression stands for: duration
/// literals, parentheses, negation, sums and differences of durations, and
/// durations scaled by or divided by a plain number.
pub(crate) fn const_seconds(expr: &Expr) -> Option<f64> {
    match const_number(expr)? {
        (seconds, true) => Some(seconds),
        (_, false) => None,
    }
}

/// A constant number and whether it is a duration (in seconds).
fn const_number(expr: &Expr) -> Option<(f64, bool)> {
    let node = expr.syntax();
    match node.kind() {
        SyntaxKind::ParenExpr => const_number(&child_exprs(node).into_iter().next()?),
        SyntaxKind::LiteralExpr => {
            let token = node
                .children_with_tokens()
                .into_iter()
                .filter_map(|e| e.as_token().cloned())
                .find(|t| !t.kind().is_trivia())?;
            let text = token.text();
            let number = |body: &str| {
                parse_int_literal(body)
                    .map(|v| v as f64)
                    .or_else(|| parse_float_literal(body))
            };
            match split_unit_literal(&text) {
                Some((body, Ty::Duration)) => {
                    let suffix = &text[body.len()..];
                    Some((in_base_unit(number(body)?, suffix), true))
                }
                Some(_) => None,
                None => Some((number(&text)?, false)),
            }
        }
        SyntaxKind::UnaryExpr => {
            let negated = node
                .children_with_tokens()
                .into_iter()
                .filter_map(|e| e.as_token().cloned())
                .any(|t| t.kind() == SyntaxKind::Minus);
            let (value, duration) = const_number(&child_exprs(node).into_iter().next()?)?;
            negated.then_some((-value, duration))
        }
        SyntaxKind::BinaryExpr => {
            let mut operands = child_exprs(node).into_iter();
            let (a, da) = const_number(&operands.next()?)?;
            let (b, db) = const_number(&operands.next()?)?;
            match (binary_op_kind(node)?, da, db) {
                (SyntaxKind::Plus, true, true) => Some((a + b, true)),
                (SyntaxKind::Minus, true, true) => Some((a - b, true)),
                (SyntaxKind::Star, true, false) => Some((a * b, true)),
                (SyntaxKind::Star, false, true) => Some((a * b, true)),
                (SyntaxKind::Slash, true, false) if b != 0.0 => Some((a / b, true)),
                (SyntaxKind::Plus, false, false) => Some((a + b, false)),
                (SyntaxKind::Minus, false, false) => Some((a - b, false)),
                (SyntaxKind::Star, false, false) => Some((a * b, false)),
                (SyntaxKind::Slash, false, false) if b != 0.0 => Some((a / b, false)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// `seconds` as whole ticks at `rate` per second, rounding up; exact for any
/// duration a whole number of nanoseconds long. `None` for a negative or
/// non-finite duration or one past the tick range.
pub(crate) fn to_ticks(seconds: f64, rate: u32) -> Option<i64> {
    let nanos = (seconds * 1e9).round();
    if !nanos.is_finite() || nanos < 0.0 || nanos > 1e27 {
        return None;
    }
    let scaled = nanos as i128 * i128::from(rate);
    let ticks = (scaled + 999_999_999) / 1_000_000_000;
    i64::try_from(ticks).ok()
}
