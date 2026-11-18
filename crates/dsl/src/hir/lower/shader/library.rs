//! The functions every shader may call without declaring them: the 2D
//! signed-distance library (`sdf_*`). A shader takes in only the ones it
//! names, and the ones those call; a `fn` of its own by the same name wins.

use std::collections::HashSet;

use crate::ast::{AstNode, ShaderDecl, ShaderFn, ShaderMember};
use crate::syntax::{SyntaxKind, SyntaxNode};

const SDF2D: &str = include_str!("sdf2d.vs");

struct Library {
    fns: Vec<(String, ShaderFn)>,
    /// For each function, the library functions it calls.
    calls: Vec<Vec<usize>>,
}

thread_local! {
    static LIBRARY: Library = parse();
}

fn parse() -> Library {
    let tokens = crate::syntax::tokenize(SDF2D);
    let parsed = crate::syntax::grammar::parse(&tokens, SDF2D);
    debug_assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    let root = SyntaxNode::new_root(parsed.root);
    let fns: Vec<(String, ShaderFn)> = root
        .descendants()
        .into_iter()
        .find_map(ShaderDecl::cast)
        .into_iter()
        .flat_map(|decl| decl.members().collect::<Vec<_>>())
        .filter_map(|m| match m {
            ShaderMember::Fn(f) => Some((f.name()?.text(), f)),
            _ => None,
        })
        .collect();
    let calls = fns
        .iter()
        .map(|(own, f)| {
            names(f.syntax())
                .filter(|n| n != own)
                .filter_map(|n| fns.iter().position(|(m, _)| *m == n))
                .collect()
        })
        .collect();
    Library { fns, calls }
}

/// The library-looking names `node` mentions.
fn names(node: &SyntaxNode) -> impl Iterator<Item = String> {
    node.descendants_with_tokens()
        .into_iter()
        .filter_map(|e| e.as_token().cloned())
        .filter(|t| t.kind() == SyntaxKind::Ident)
        .map(|t| t.text())
        .filter(|n| n.starts_with("sdf_"))
}

/// The library functions `decl` calls, directly or through each other, in
/// library order, leaving out those `decl` declares itself.
pub(super) fn used_by(decl: &ShaderDecl) -> Vec<ShaderFn> {
    let own: HashSet<String> = decl
        .members()
        .filter_map(|m| match m {
            ShaderMember::Fn(f) => f.name().map(|n| n.text()),
            _ => None,
        })
        .collect();
    let mentioned: HashSet<String> = names(decl.syntax()).collect();
    if mentioned.is_empty() {
        return Vec::new();
    }
    LIBRARY.with(|lib| {
        let mut taken = vec![false; lib.fns.len()];
        let mut stack: Vec<usize> = lib
            .fns
            .iter()
            .enumerate()
            .filter(|(_, (n, _))| mentioned.contains(n) && !own.contains(n))
            .map(|(i, _)| i)
            .collect();
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut taken[i], true) {
                continue;
            }
            stack.extend(
                lib.calls[i]
                    .iter()
                    .copied()
                    .filter(|&c| !own.contains(&lib.fns[c].0)),
            );
        }
        lib.fns
            .iter()
            .zip(taken)
            .filter(|(_, t)| *t)
            .map(|((_, f), _)| f.clone())
            .collect()
    })
}
