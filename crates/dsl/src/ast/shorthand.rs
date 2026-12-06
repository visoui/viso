//! Where a bare enum variant may stand for its qualified path.
//!
//! Wherever typing knows the type a value is to have (a property's value, a
//! record field's, an argument, a list item, a typed `let`, an assignment, a
//! `return`, the other side of `==`), a one-segment name may be a variant of
//! that type's enum: `center` for `Align::center`, `fill { weight: 2.0 }`
//! for `Sizing::fill { weight: 2.0 }`, `superellipse(3.0)` for
//! `CornerShape::superellipse(3.0)`. The resolver leaves a bare name it
//! cannot resolve to typing, which reads it against the expected type or
//! reports it. Parentheses opt out: `(center)` always reads the value
//! `center`.

use crate::syntax::{SyntaxKind, SyntaxNode};

use super::{AstNode, PathExpr};

/// Whether `value` is a bare name (`center`), a record literal with a bare
/// head (`fill { .. }`) or a call of a bare name (`superellipse(3.0)`) that
/// an expected enum may supply the owner of.
pub fn is_shorthand_site(value: &SyntaxNode) -> bool {
    let bare = match value.kind() {
        SyntaxKind::PathExpr => is_bare_name(value) && !is_callee(value),
        SyntaxKind::RecordExpr => bare_record_head(value),
        SyntaxKind::CallExpr => bare_callee(value).is_some(),
        _ => false,
    };
    bare && !parenthesized(value)
}

/// Whether `path`, a call's callee, is a bare name an expected enum may
/// supply the owner of.
pub fn is_shorthand_callee(path: &SyntaxNode) -> bool {
    path.parent().is_some_and(|call| {
        call.kind() == SyntaxKind::CallExpr
            && bare_callee(&call).as_ref() == Some(path)
            && !parenthesized(&call)
    })
}

/// A path of one name, without `::`.
fn is_bare_name(path: &SyntaxNode) -> bool {
    PathExpr::cast(path.clone()).is_some_and(|p| {
        let mut segments = p.segments();
        segments
            .next()
            .is_some_and(|s| matches!(s.kind(), SyntaxKind::Ident | SyntaxKind::RawIdent))
            && segments.next().is_none()
    }) && !has_token(path, SyntaxKind::ColonColon)
}

/// Whether `path` is the callee of the call around it.
fn is_callee(path: &SyntaxNode) -> bool {
    path.parent().is_some_and(|call| {
        call.kind() == SyntaxKind::CallExpr
            && call.children().into_iter().next().as_ref() == Some(path)
    })
}

/// Whether `node` is written in parentheses.
fn parenthesized(node: &SyntaxNode) -> bool {
    node.parent()
        .is_some_and(|p| p.kind() == SyntaxKind::ParenExpr)
}

/// The callee of `call` when it is a bare name, without generic arguments.
fn bare_callee(call: &SyntaxNode) -> Option<SyntaxNode> {
    let mut children = call.children().into_iter();
    let callee = children.next()?;
    let generic = call
        .children()
        .into_iter()
        .any(|c| c.kind() == SyntaxKind::GenericCallArgs);
    (callee.kind() == SyntaxKind::PathExpr && is_bare_name(&callee) && !generic).then_some(callee)
}

/// Whether a record literal's head is one name, without generic arguments.
fn bare_record_head(record: &SyntaxNode) -> bool {
    let mut names = 0;
    for element in record.children_with_tokens() {
        if let Some(node) = element.as_node()
            && node.kind() == SyntaxKind::GenericCallArgs
        {
            return false;
        }
        let Some(token) = element.as_token() else {
            continue;
        };
        match token.kind() {
            SyntaxKind::LBrace => break,
            SyntaxKind::Ident | SyntaxKind::RawIdent => names += 1,
            SyntaxKind::ColonColon => return false,
            _ => {}
        }
    }
    names == 1
}

fn has_token(node: &SyntaxNode, kind: SyntaxKind) -> bool {
    node.children_with_tokens()
        .into_iter()
        .any(|e| e.as_token().is_some_and(|t| t.kind() == kind))
}
