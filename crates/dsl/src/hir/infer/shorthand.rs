//! Bare enum variants: where a value's expected type is an enum (or its
//! `Option`), `center` stands for `Align::center`, `fill { weight: 2.0 }`
//! for `Sizing::fill { weight: 2.0 }` and `superellipse(3.0)` for
//! `CornerShape::superellipse(3.0)`.

use super::{InferCx, VariantPayload};
use crate::ast::{AstNode, Expr};
use crate::diag::{Applicability, Diagnostic, Fix, TextEdit};
use crate::hir::ty::Ty;
use crate::resolve::SymbolId;
use crate::resolve::suggest::{Candidate, attach, nearest};
use crate::syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

impl InferCx<'_> {
    /// The enum `expected` names, directly or inside its `Option`.
    pub(super) fn expected_enum<'t>(&self, expected: Option<&'t Ty>) -> Option<(&'t Ty, SymbolId)> {
        let ty = match expected? {
            Ty::Option(inner) => inner.as_ref(),
            ty => ty,
        };
        let Ty::Named(id, _) = ty else {
            return None;
        };
        self.env.enum_variants(*id)?;
        Some((ty, *id))
    }

    /// The expected enum with the index of its variant `name`.
    fn expected_variant<'t>(
        &self,
        expected: Option<&'t Ty>,
        name: &str,
    ) -> Option<(&'t Ty, SymbolId, usize)> {
        let (ty, id) = self.expected_enum(expected)?;
        let index = self
            .env
            .enum_variants(id)?
            .iter()
            .position(|v| v.name == name)?;
        Some((ty, id, index))
    }

    /// Notes that the source at `at` may be written `text`.
    pub(super) fn note_shorter(&self, at: crate::syntax::TextRange, text: impl Into<String>) {
        self.env.note_shorter(at, text.into());
    }

    /// Notes that the qualified variant at `at` (`Align::center`, the callee
    /// of `Track::fr(1.0)`, the head of `Sizing::fill { .. }`) of the value
    /// `site`, a variant of the enum `owner`, may be written as its bare
    /// `variant` where `owner` is expected.
    pub(super) fn shorter_variant(
        &self,
        site: &SyntaxNode,
        at: crate::syntax::TextRange,
        owner: SymbolId,
        variant: &SyntaxToken,
        expected: Option<&Ty>,
    ) {
        let parenthesized = site
            .parent()
            .is_some_and(|p| p.kind() == SyntaxKind::ParenExpr);
        if !parenthesized
            && self
                .expected_enum(expected)
                .is_some_and(|(_, id)| id == owner)
        {
            self.note_shorter(at, variant.text());
        }
    }

    /// Notes that `value`, a qualified variant (`Tone::loud`, `Tone::of(1)`)
    /// compared with a value of type `other`, may be written bare where
    /// `other` is its enum.
    pub(super) fn shorter_compared(&self, value: &Expr, other: &Ty) {
        let node = value.syntax();
        let path = match node.kind() {
            SyntaxKind::PathExpr => node.clone(),
            SyntaxKind::CallExpr => match node.children().into_iter().next() {
                Some(callee) => callee,
                None => return,
            },
            _ => return,
        };
        let Some(path_expr) = crate::ast::PathExpr::cast(path.clone()) else {
            return;
        };
        let segments: Vec<SyntaxToken> = path_expr.segments().collect();
        let [owner, variant] = segments.as_slice() else {
            return;
        };
        let Some(crate::resolve::Resolution::Symbol(id)) = self.refs.get(&owner.text_range())
        else {
            return;
        };
        let is_variant = self
            .env
            .enum_variants(*id)
            .is_some_and(|vs| vs.iter().any(|v| v.name == variant.text()));
        if is_variant {
            self.shorter_variant(node, path.text_range(), *id, variant, Some(other));
        }
    }

    /// Notes that the callee `path` (`EdgeInsets::axes`) of the call `node`
    /// to an associated function `name` of `owner` may be written `axes`
    /// where `owner` is expected. A constructor named `new` keeps its type.
    pub(super) fn shorter_assoc(
        &self,
        node: &SyntaxNode,
        path: &SyntaxNode,
        owner: SymbolId,
        name: &SyntaxToken,
        expected: Option<&Ty>,
    ) {
        let expected_owner = match expected {
            Some(Ty::Option(inner)) => inner.as_ref(),
            Some(ty) => ty,
            None => return,
        };
        let parenthesized = node
            .parent()
            .is_some_and(|p| p.kind() == SyntaxKind::ParenExpr);
        if name.text() != "new"
            && !parenthesized
            && matches!(expected_owner, Ty::Named(id, _) if *id == owner)
            && self.expected_assoc(name, expected).is_some()
        {
            self.note_shorter(path.text_range(), name.text());
        }
    }

    /// The record the literal without a type name at `at` builds.
    pub(crate) fn anonymous_record(&self, at: crate::syntax::TextRange) -> Option<SymbolId> {
        self.anonymous.get(&at).copied()
    }

    /// Notes that the bare name `head` stands for variant `index` of `id`.
    fn note_shorthand(&mut self, head: &SyntaxToken, id: SymbolId, index: usize) {
        self.shorthands.insert(head.text_range(), (id, index));
        self.env.settle_deferred(head.text_range());
    }

    /// Whether `value` is a bare name, a call of one or a record literal
    /// with a bare head that nothing in scope declares: what an expected enum
    /// would read as its variant.
    pub(super) fn awaits_enum(&self, value: &Expr) -> bool {
        let node = value.syntax();
        if !crate::ast::is_shorthand_site(node) {
            return false;
        }
        let named = match node.kind() {
            SyntaxKind::CallExpr => node.children().into_iter().next(),
            _ => Some(node.clone()),
        };
        let head = named.and_then(|n| {
            n.children_with_tokens()
                .into_iter()
                .filter_map(|e| e.as_token().cloned())
                .find(|t| matches!(t.kind(), SyntaxKind::Ident | SyntaxKind::RawIdent))
        });
        head.is_some_and(|h| !self.refs.contains_key(&h.text_range()))
    }

    /// The variant a bare name or record head at `at` stands for, when typing
    /// read it as one.
    pub(crate) fn shorthand_at(&self, at: crate::syntax::TextRange) -> Option<(SymbolId, usize)> {
        self.shorthands.get(&at).copied()
    }

    /// Types the bare name `head` (`node`) that nothing in scope declares: a
    /// variant of the expected enum, which a unit variant or a record variant
    /// whose fields all have defaults is; else the name is unresolved.
    pub(super) fn infer_shorthand(
        &mut self,
        node: &SyntaxNode,
        head: &SyntaxToken,
        expected: Option<&Ty>,
    ) -> Ty {
        let name = head.text();
        let name = name.trim_start_matches("r#");
        let Some((ty, id, index)) = self.expected_variant(expected, name) else {
            self.unresolved_shorthand(head, expected);
            return Ty::Unknown;
        };
        let ty = ty.clone();
        let owner = self.describe(&Ty::named(id));
        let payload = self
            .env
            .enum_variants(id)
            .and_then(|vs| vs.get(index))
            .map(|v| v.payload.clone());
        let message = match payload {
            Some(VariantPayload::Record(fields)) if fields.iter().any(|f| !f.has_default) => {
                let missing: Vec<String> = fields
                    .iter()
                    .filter(|f| !f.has_default)
                    .map(|f| format!("{}: …", f.name))
                    .collect();
                Some(format!(
                    "`{owner}::{name}` has fields without defaults: `{name} {{ {} }}`",
                    missing.join(", ")
                ))
            }
            Some(VariantPayload::Tuple(_)) => Some(format!(
                "`{owner}::{name}` carries values: `{owner}::{name}(…)`"
            )),
            _ => None,
        };
        if let Some(message) = message {
            self.diagnostics
                .push(Diagnostic::error("E2103", node.text_range(), message));
        }
        self.note_shorthand(head, id, index);
        self.check_against(ty, expected, node)
    }

    /// Types the call `node` of the bare name `head` that nothing in scope
    /// declares: a variant of the expected enum that carries values, its
    /// arguments checked against them; else the name is unresolved.
    pub(super) fn infer_call_shorthand(
        &mut self,
        node: &SyntaxNode,
        head: &SyntaxToken,
        args: &[Expr],
        expected: Option<&Ty>,
    ) -> Ty {
        let name = head.text();
        let name = name.trim_start_matches("r#");
        let Some((_, id, index)) = self.expected_variant(expected, name) else {
            if let Some(ty) = self.assoc_shorthand(head, args, expected, node) {
                self.env.settle_deferred(head.text_range());
                return ty;
            }
            self.unresolved_shorthand(head, expected);
            self.infer_args_alone(args);
            return Ty::Unknown;
        };
        self.note_shorthand(head, id, index);
        let payload = self
            .env
            .enum_variants(id)
            .and_then(|vs| vs.get(index))
            .map(|v| v.payload.clone());
        let owner = self.describe(&Ty::named(id));
        let message = match payload {
            Some(VariantPayload::Tuple(_)) => {
                return match self.variant_value(id, head) {
                    Ty::Fn(params, ret) => {
                        self.variant_call(id, (params, *ret), args, expected, node)
                    }
                    _ => {
                        self.infer_args_alone(args);
                        Ty::Unknown
                    }
                };
            }
            Some(VariantPayload::Record(_)) => {
                format!("`{owner}::{name}` takes fields, not values: `{name} {{ .. }}`")
            }
            _ => format!("`{owner}::{name}` carries no values: `{name}`"),
        };
        self.diagnostics
            .push(Diagnostic::error("E2103", node.text_range(), message));
        self.infer_args_alone(args);
        Ty::Unknown
    }

    /// Reports `E2002` where the callee `head` of the call `node` resolves to
    /// a value but also names a variant of the expected enum that carries
    /// values, or an associated function of the expected type.
    pub(super) fn check_call_shorthand_ambiguity(
        &mut self,
        node: &SyntaxNode,
        head: &SyntaxToken,
        expected: Option<&Ty>,
    ) {
        if !crate::ast::is_shorthand_site(node) {
            return;
        }
        let name = head.text();
        let name = name.trim_start_matches("r#");
        let variant = self
            .expected_variant(expected, name)
            .filter(|(_, id, index)| {
                self.env
                    .enum_variants(*id)
                    .and_then(|vs| vs.get(*index))
                    .is_some_and(|v| matches!(v.payload, VariantPayload::Tuple(_)))
            });
        let (owner, what) = match variant {
            Some((_, id, _)) => (self.describe(&Ty::named(id)), "variant"),
            None if self.expected_assoc(head, expected).is_some() => {
                let ty = match expected {
                    Some(Ty::Option(inner)) => inner.as_ref(),
                    Some(ty) => ty,
                    None => return,
                };
                (self.describe(ty), "function")
            }
            None => return,
        };
        let mut diagnostic = Diagnostic::error(
            "E2002",
            head.text_range(),
            format!("`{name}` is both a value in scope and a {what} of `{owner}`"),
        );
        diagnostic.fixes.push(Fix {
            title: format!("use the {what} `{owner}::{name}`"),
            applicability: Applicability::MaybeIncorrect,
            edits: vec![TextEdit::new(head.text_range(), format!("{owner}::{name}"))],
        });
        diagnostic.fixes.push(Fix {
            title: format!("call the value `{name}`"),
            applicability: Applicability::MaybeIncorrect,
            edits: vec![TextEdit::new(
                node.text_range(),
                format!("({})", node.text()),
            )],
        });
        self.diagnostics.push(diagnostic);
    }

    /// The variant a bare record head `head` stands for, when the expected
    /// enum has a record variant of that name; `None` (reported) otherwise.
    pub(super) fn record_shorthand(
        &mut self,
        head: &SyntaxToken,
        expected: Option<&Ty>,
    ) -> Option<(SymbolId, usize)> {
        let name = head.text();
        match self.expected_variant(expected, name.trim_start_matches("r#")) {
            Some((_, id, index)) => {
                self.note_shorthand(head, id, index);
                Some((id, index))
            }
            None => {
                self.unresolved_shorthand(head, expected);
                None
            }
        }
    }

    /// Raises the resolver's `E2001` for `head`, offering the expected enum's
    /// nearest variants too. A name the resolver left unreported (one an
    /// unresolved import names) stays so.
    fn unresolved_shorthand(&mut self, head: &SyntaxToken, expected: Option<&Ty>) {
        let text = head.text();
        let at = head.text_range();
        let Some(mut diagnostic) = self.env.deferred_unresolved(at) else {
            return;
        };
        if let Some((_, id)) = self.expected_enum(expected) {
            let owner = self.describe(&Ty::named(id));
            diagnostic.message = format!("no value or `{owner}` variant named `{text}`");
            let env = self.env;
            let variants = env.enum_variants(id).unwrap_or_default();
            let suggestions = nearest(
                &text,
                variants.iter().map(|v| Candidate {
                    name: v.name.as_str(),
                    declared_at: env.declaration_site(id, v.declared_at),
                }),
            );
            attach(&mut diagnostic, at, &suggestions);
        }
        self.diagnostics.push(diagnostic);
    }

    /// Reports `E2002` where the bare name `head` (`node`) resolves to a value
    /// but also names a variant of the expected enum.
    pub(super) fn check_shorthand_ambiguity(
        &mut self,
        node: &SyntaxNode,
        head: &SyntaxToken,
        expected: Option<&Ty>,
    ) {
        if !crate::ast::is_shorthand_site(node) {
            return;
        }
        let name = head.text();
        let name = name.trim_start_matches("r#");
        let Some((_, id, _)) = self.expected_variant(expected, name) else {
            return;
        };
        let owner = self.describe(&Ty::named(id));
        let range = node.text_range();
        let mut diagnostic = Diagnostic::error(
            "E2002",
            head.text_range(),
            format!("`{name}` is both a value in scope and a variant of `{owner}`"),
        );
        diagnostic.fixes.push(Fix {
            title: format!("use the variant `{owner}::{name}`"),
            applicability: Applicability::MaybeIncorrect,
            edits: vec![TextEdit::new(range, format!("{owner}::{name}"))],
        });
        diagnostic.fixes.push(Fix {
            title: format!("use the value `({name})`"),
            applicability: Applicability::MaybeIncorrect,
            edits: vec![TextEdit::new(range, format!("({name})"))],
        });
        self.diagnostics.push(diagnostic);
    }
}
