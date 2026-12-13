//! Microbench for the `FileTree` control:
//!
//! - `file_tree/build_wide`: build a tree of one folder over 1000 files,
//!   through the public builder.
//! - `file_tree/toggle_frame`: open or close that folder through the handle
//!   and run the structure hook that brings the list along: the work one
//!   open or close does before the list reconciles.
//!
//! It drives only `viso-ui` + `viso-widgets`. Run release
//! (`cargo bench -p viso-widgets --bench file_tree`); debug timing is not a
//! performance result.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use viso_ui::{
    BindingTable, BuildCx, EffectStore, NodeStore, SemanticProjector, StateStore, TextEdits,
    VirtualLists, run_structure_hooks,
};
use viso_widgets::{FileTreeHandle, NodeKey, TreeNode, file_tree};

const WIDE: u64 = 1000;

struct Rig {
    store: NodeStore,
    states: StateStore,
    bindings: BindingTable,
    lists: VirtualLists,
    effects: EffectStore,
    handle: FileTreeHandle,
}

fn wide_roots() -> Vec<TreeNode> {
    let children: Vec<TreeNode> = (1..=WIDE)
        .map(|k| TreeNode::file(NodeKey(k), "f"))
        .collect();
    vec![TreeNode::dir(NodeKey(0), "root", children)]
}

fn build() -> Rig {
    let mut store = NodeStore::new();
    let mut states = StateStore::new();
    let mut bindings = BindingTable::new();
    let mut lists = VirtualLists::new();
    let mut text_edits = TextEdits::new();
    let mut projectors = SemanticProjector::new();
    let handle: FileTreeHandle = states.handle();
    {
        let mut cx = BuildCx::with_reactive(
            &mut store,
            &mut states,
            &mut bindings,
            &mut lists,
            &mut text_edits,
            &mut projectors,
        );
        file_tree(wide_roots())
            .open(NodeKey(0))
            .handle(handle)
            .build(&mut cx);
    }
    Rig {
        store,
        states,
        bindings,
        lists,
        effects: EffectStore::new(),
        handle,
    }
}

fn bench_file_tree(c: &mut Criterion) {
    c.bench_function("file_tree/build_wide", |b| {
        b.iter(|| black_box(build().store.arena().live_count()));
    });

    c.bench_function("file_tree/toggle_frame", |b| {
        let mut r = build();
        let ev = viso_ui::PointerEvent {
            x: 0.0,
            y: 0.0,
            phase: viso_ui::PointerPhase::Move,
            buttons: viso_ui::PointerButtons::NONE,
            modifiers: viso_ui::Modifiers::default(),
        };
        let mut changed = Vec::new();
        b.iter(|| {
            {
                let mut cx = viso_ui::EventCx::__new_pointer(&mut r.states, &r.bindings, &ev);
                r.handle.toggle(&mut cx, NodeKey(0));
            }
            changed.clear();
            r.states.take_pending(&mut changed);
            run_structure_hooks(
                &mut r.store,
                &mut r.states,
                &mut r.bindings,
                &mut r.effects,
                &mut r.lists,
                &changed,
            );
            black_box(&r.store);
        });
    });
}

criterion_group!(benches, bench_file_tree);
criterion_main!(benches);
