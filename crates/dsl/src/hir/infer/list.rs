//! The methods of `List<T>`: `len`, `is_empty`, `get`, `first`, `last`,
//! `contains` and `enumerate` read any list; `push`, `insert`, `remove`, `pop`, `clear` and
//! `retain` edit the list a writable place holds — a `state`, a mutable local,
//! or a field or element of one — as an assignment to it does. On a list of
//! `Option`s, `get`, `first`, `last` and `pop` would give an `Option` of an
//! `Option`, which no value has (`E2113`).

use super::InferCx;
use crate::ast::{AstNode, Expr};
use crate::diag::Diagnostic;
use crate::hir::ty::Ty;
use crate::resolve::suggest::{Candidate, attach, nearest};
use crate::syntax::{SyntaxNode, SyntaxToken};

/// Every method a list has.
pub(crate) const LIST_METHODS: [&str; 13] = [
    "len",
    "is_empty",
    "get",
    "first",
    "last",
    "contains",
    "enumerate",
    "push",
    "insert",
    "remove",
    "pop",
    "clear",
    "retain",
];

/// Whether list method `name` edits its receiver in place.
pub(crate) fn edits_receiver(name: &str) -> bool {
    matches!(
        name,
        "push" | "insert" | "remove" | "pop" | "clear" | "retain"
    )
}

impl InferCx<'_> {
    /// Types `recv.name(args)` on a receiver of `List<elem>`.
    pub(super) fn list_method(
        &mut self,
        name: &SyntaxToken,
        recv: &Expr,
        elem: &Ty,
        args: &[Expr],
        expected: Option<&Ty>,
        node: &SyntaxNode,
    ) -> Ty {
        let elem = elem.clone();
        let option = || Ty::Option(Box::new(elem.clone()));
        let text = name.text();
        let (params, ret) = match text.as_str() {
            "len" => (vec![], Ty::I64),
            "is_empty" => (vec![], Ty::Bool),
            "get" => (vec![Ty::I64], option()),
            "first" | "last" | "pop" => (vec![], option()),
            "contains" => {
                self.check_comparable(&elem, name.text_range());
                (vec![elem.clone()], Ty::Bool)
            }
            "enumerate" => (
                vec![],
                Ty::List(Box::new(Ty::Tuple(vec![Ty::I64, elem.clone()]))),
            ),
            "push" => (vec![elem.clone()], Ty::Unit),
            "insert" => (vec![Ty::I64, elem.clone()], Ty::Unit),
            "remove" => (vec![Ty::I64], elem.clone()),
            "clear" => (vec![], Ty::Unit),
            "retain" => (
                vec![Ty::Fn(vec![elem.clone()], Box::new(Ty::Bool))],
                Ty::Unit,
            ),
            _ => {
                let message = format!(
                    "no method `{text}` on `{}`",
                    self.describe(&Ty::List(Box::new(elem.clone())))
                );
                let mut diagnostic = Diagnostic::error("E2001", name.text_range(), message);
                let suggestions = nearest(
                    &text,
                    LIST_METHODS.iter().map(|name| Candidate {
                        name,
                        declared_at: None,
                    }),
                );
                attach(&mut diagnostic, name.text_range(), &suggestions);
                self.diagnostics.push(diagnostic);
                self.infer_args_alone(args);
                return Ty::Unknown;
            }
        };
        if args.len() != params.len() {
            let message = format!(
                "`{text}` takes {} argument{}, but {} {} given",
                params.len(),
                if params.len() == 1 { "" } else { "s" },
                args.len(),
                if args.len() == 1 { "is" } else { "are" },
            );
            self.diagnostics
                .push(Diagnostic::error("E2103", node.text_range(), message));
            self.infer_args_alone(args);
            return ret;
        }
        if matches!(text.as_str(), "get" | "first" | "last" | "pop")
            && matches!(elem, Ty::Option(_))
            && !elem.has_nested_option()
        {
            self.nested_option_read(&text, &elem, &ret, node);
        }
        if edits_receiver(&text) {
            self.check_writable(recv.syntax());
            self.env.record_list_write(node.text_range());
        }
        self.apply_signature(args, (params, ret), expected, node)
    }

    /// Reports `E2113` at `node`: the reader `name` on a list of `elem`, itself
    /// an `Option`, would give `ret`, an `Option` of an `Option`.
    fn nested_option_read(&mut self, name: &str, elem: &Ty, ret: &Ty, node: &SyntaxNode) {
        let absent = if name == "get" {
            "an index past the end"
        } else {
            "an empty list"
        };
        let message = format!(
            "an `Option` cannot hold another `Option`: `{name}` on a `{}` would give an `{}`, \
             where {absent} and a `None` element would be the same value",
            self.describe(&Ty::List(Box::new(elem.clone()))),
            self.describe(ret),
        );
        let mut diagnostic = Diagnostic::error("E2113", node.text_range(), message);
        diagnostic.notes.push(format!(
            "check the list's length, then index it (`list[i]`) or remove from it \
             (`list.remove(i)`): either gives the element's `{}` itself",
            self.describe(elem)
        ));
        self.diagnostics.push(diagnostic);
    }
}
