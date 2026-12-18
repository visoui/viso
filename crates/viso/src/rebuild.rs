//! Building a standard Rust widget's content again, as a property it cannot
//! show in place changes.

use viso_behavior::Value;
use viso_ui::{BuildCx, NodeId, StructureCx};

/// Frees what `node` holds and builds `build` inside it in its place.
pub(crate) fn build_again(
    cx: &mut StructureCx<'_>,
    node: NodeId,
    build: impl FnOnce(&mut BuildCx<'_>),
) {
    let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
    let mut scratch = Vec::new();
    for kid in kids {
        cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
    }
    let mut cx = BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
    build(&mut cx);
}

/// Puts `value`'s text in `slot`; whether that is new.
pub(crate) fn retext(slot: &mut Option<String>, value: &Value) -> bool {
    let text = value.as_str().unwrap_or_default();
    if slot.as_deref() == Some(text) {
        return false;
    }
    *slot = Some(text.to_owned());
    true
}
