# viso-ui

The retained UI runtime of Viso. The UI is a tree of nodes in a `NodeArena`,
addressed by generational `NodeId`s, built by components through a
`BuildCx`. State lives in a `StateStore`, and a change marks only what reads
it dirty, by kind (`DirtyClass`), instead of rebuilding the tree. Around the
tree the crate keeps layout, styling, input routing and focus, gestures,
text editing, animation and semantics, and turns the laid-out tree into
paint for the renderer.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::ui` and puts the common names (`Component`, `BuildCx`, `State`,
`FlexStyle`, `Semantics` and more) in its prelude; depend on this one
directly only to write a widget library against the UI runtime alone, as
`viso-widgets` does.

```rust
use viso_ui::{Axis, BuildCx, Component, FlexStyle, LeafStyle, NodeStore};

struct Row;

impl Component for Row {
    fn build(&self, cx: &mut BuildCx<'_>) {
        cx.flex(FlexStyle { axis: Axis::Row, gap: 8.0, ..Default::default() }, |cx| {
            cx.leaf(LeafStyle::default());
            cx.leaf(LeafStyle::default());
        });
    }
}

let mut store = NodeStore::new();
let mut cx = BuildCx::new(&mut store);
Row.build(&mut cx);
```

- Layout: flex, flow, grid, stack, masonry, absolute and scroll containers,
  and virtual lists that mount only the rows near the view.
- Reactive state: `State`, computed values (`ComputedStore`) and effects
  (`EffectStore`).
- Input: pointer, key and scroll routing, focus, drag and drop, pinch, long
  press, and text editing with IME.
- Animation: look transitions, `Keyframes`, `Spring` and `Timeline`.
- `Semantics` and `SemanticsTree` for screen readers, `Theme` for tokens,
  and `Navigator` with `router_view` for typed routes.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
