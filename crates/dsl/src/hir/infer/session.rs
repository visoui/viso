//! The calls a view makes on the session its root runs, through the binding
//! the session's library declares ([`NativeSession`]), `game` for a game:
//! `game.<query>()` reads a system's `@query` function by name, each of the
//! session's reads (`game.tick()`) its value, and each of its actions
//! (`game.pause()`) calls the library's function of that name. Anything else
//! on the binding is `E2001`; a view of a package without a system has no
//! session to read.

use viso_behavior::native::NativeSession;
use viso_schema::view::SessionRead;

use super::InferCx;
use crate::ast::{AstNode, Expr, FieldExpr, PathExpr};
use crate::diag::Diagnostic;
use crate::hir::ty::Ty;
use crate::resolve::Resolution;
use crate::resolve::suggest::{Candidate, attach, nearest};
use crate::syntax::{SyntaxNode, SyntaxToken, TextRange};

/// A system's `@query` function, as a view reads it through the session's
/// binding, `game.<name>()`.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryDecl {
    /// The function's name, which the view calls it by.
    pub name: String,
    /// The system declaring it.
    pub system: String,
    /// What it returns.
    pub ret: Ty,
    /// The span of the function's name.
    pub at: TextRange,
}

impl InferCx<'_> {
    /// The session read the call at `range` makes.
    pub(crate) fn session_read_at(&self, range: TextRange) -> Option<&SessionRead> {
        self.session_calls.get(&range)
    }

    /// Types `binding.name(args)`, the call `node`.
    pub(super) fn session_method_call(
        &mut self,
        binding: &str,
        name: &SyntaxToken,
        args: &[Expr],
        expected: Option<&Ty>,
        node: &SyntaxNode,
    ) -> Ty {
        let text = name.text();
        let text = text.trim_start_matches("r#");
        let session = self.env.session().filter(|s| s.binding == binding);
        let Some(session) = session else {
            self.diagnostics.push(Diagnostic::error(
                "E2001",
                name.text_range(),
                format!(
                    "`{binding}` reads the session a view's root runs, and the package declares \
                     no `system` it drives"
                ),
            ));
            self.infer_args_alone(args);
            return Ty::Unknown;
        };
        if !args.is_empty() {
            self.diagnostics.push(Diagnostic::error(
                "E2103",
                node.text_range(),
                format!("`{binding}.{text}` takes no arguments"),
            ));
            self.infer_args_alone(args);
        }
        if session.actions.contains(&text) {
            let natives = self.env.natives();
            let library = natives
                .and_then(|n| n.session(binding))
                .map(|(l, _)| l.path);
            let entry = library
                .and_then(|path| natives?.function(&format!("{path}::{text}")))
                .map(|e| e.id);
            if let Some(id) = entry {
                self.record_native(node.text_range(), id, false);
            }
            return self.check_against(Ty::Unit, expected, node);
        }
        let (read, ty) = if let Some(read) = session.reads.iter().find(|r| r.name == text) {
            let package = self.env.package_types();
            (
                SessionRead::Value(read.name.into()),
                Ty::from_schema(&read.ty, &package),
            )
        } else if let Some(decl) = self.env.system_queries().iter().find(|q| q.name == text) {
            (
                SessionRead::System {
                    system: decl.system.as_str().into(),
                    function: decl.name.as_str().into(),
                },
                decl.ret.clone(),
            )
        } else {
            self.unknown_query(session, name, text);
            return Ty::Unknown;
        };
        self.session_calls.insert(node.text_range(), read);
        self.check_against(ty, expected, node)
    }

    /// `E2001` for `binding.text`, which names no read, query or action, with
    /// the nearest names.
    fn unknown_query(&mut self, session: &NativeSession, name: &SyntaxToken, text: &str) {
        let binding = session.binding;
        let standard: Vec<&str> = session
            .reads
            .iter()
            .map(|r| r.name)
            .chain(session.actions.iter().copied())
            .collect();
        let mut diagnostic = Diagnostic::error(
            "E2001",
            name.text_range(),
            format!(
                "`{binding}` has no `{text}`: a view reads a system's `@query fn` by name, or {}",
                standard
                    .iter()
                    .map(|n| format!("`{n}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        let queries = self.env.system_queries();
        let names = queries
            .iter()
            .map(|q| q.name.as_str())
            .chain(standard.iter().copied())
            .map(|name| Candidate {
                name,
                declared_at: None,
            });
        let suggestions = nearest(text, names);
        attach(&mut diagnostic, name.text_range(), &suggestions);
        self.diagnostics.push(diagnostic);
    }

    /// The binding and method name of `callee`, a field access, when its
    /// receiver is a bare session binding.
    pub(super) fn session_receiver(&self, callee: &SyntaxNode) -> Option<(String, SyntaxToken)> {
        let field = FieldExpr::cast(callee.clone())?;
        let path = PathExpr::cast(field.receiver()?.syntax().clone())?;
        let mut segments = path.segments();
        let head = segments.next()?;
        if segments.next().is_some()
            || self.refs.get(&head.text_range()) != Some(&Resolution::Session)
        {
            return None;
        }
        Some((head.text().to_string(), field.field()?))
    }

    /// `E2001` for a session binding read as a value rather than through a
    /// call.
    pub(super) fn bare_session(&mut self, at: TextRange) -> Ty {
        self.diagnostics.push(Diagnostic::error(
            "E2001",
            at,
            "a session binding is not a value: read it through a call, as `game.tick()` or a \
             system's `@query fn`",
        ));
        Ty::Unknown
    }
}
