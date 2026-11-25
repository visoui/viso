//! Name and number trees: sorted maps a file spreads over a tree of nodes,
//! each leaf holding its keys and values in one array.

use std::collections::HashSet;

use super::document::Document;
use super::syntax::Object;

/// The most entries a tree is read to.
const MAX_ENTRIES: usize = 1 << 20;

/// Every entry of the number tree `root`, in the order its nodes give them.
pub(crate) fn numbers(doc: &Document, root: &Object) -> Vec<(i64, Object)> {
    let mut out = Vec::new();
    walk(doc, root, "Nums", &mut HashSet::new(), 0, &mut |k, v| {
        if let Some(k) = k.as_i64() {
            out.push((k, v.clone()));
        }
        out.len() < MAX_ENTRIES
    });
    out
}

/// Every entry of the name tree `root`, in the order its nodes give them.
pub(crate) fn names(doc: &Document, root: &Object) -> Vec<(Vec<u8>, Object)> {
    let mut out = Vec::new();
    walk(doc, root, "Names", &mut HashSet::new(), 0, &mut |k, v| {
        if let Some(k) = k.as_str() {
            out.push((k.to_vec(), v.clone()));
        }
        out.len() < MAX_ENTRIES
    });
    out
}

/// Calls `each` on the entries of the tree under `node`, leaves' entries
/// under `leaf`, until it answers `false`; `false` once it has.
fn walk(
    doc: &Document,
    node: &Object,
    leaf: &str,
    seen: &mut HashSet<u32>,
    depth: u32,
    each: &mut dyn FnMut(&Object, &Object) -> bool,
) -> bool {
    if depth > 32 {
        return true;
    }
    if let Object::Ref(r) = node
        && !seen.insert(r.num)
    {
        return true;
    }
    let node = doc.resolve(node);
    let Some(dict) = node.as_dict() else {
        return true;
    };
    if let Some(entries) = doc.lookup(dict, leaf)
        && let Some(entries) = entries.as_array()
    {
        for pair in entries.as_chunks::<2>().0 {
            let key = doc.resolve(&pair[0]);
            if !each(&key, &pair[1]) {
                return false;
            }
        }
    }
    if let Some(kids) = doc.lookup(dict, "Kids")
        && let Some(kids) = kids.as_array()
    {
        for kid in kids {
            if !walk(doc, kid, leaf, seen, depth + 1, each) {
                return false;
            }
        }
    }
    true
}
