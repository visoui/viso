# viso-widgets

The official widget kit of Viso: controls, layout containers, lists and
grids, navigation, overlays, adaptive layouts and desktop shell pieces. Each
widget is a `viso_ui::Component` with a builder function (`button`, `label`,
`view`, ...) and a style struct; building it declares retained nodes into a
`BuildCx`, with the semantics screen readers need.

This crate is a part of [Viso](https://viso.im). Apps depend on the
[`viso`](https://crates.io/crates/viso) crate, which re-exports it as
`viso::widgets` and puts the common widgets in its prelude; depend on this
one directly only to build widgets on `viso-ui` alone, without the rest of
Viso.

```rust
use viso_ui::{Axis, BuildCx, Component, NodeStore};
use viso_widgets::{ViewStyle, button, label, view};

let screen = view(ViewStyle { axis: Axis::Column, gap: 8.0, ..Default::default() })
    .children(|cx| {
        label("Hello").build(cx);
        button("Save").on_click(|_cx| {}).build(cx);
    });

let mut store = NodeStore::new();
let mut cx = BuildCx::new(&mut store);
screen.build(&mut cx);
```

- Controls: `Button`, `CheckBox`, `Toggle`, `RadioGroup`, `Slider`,
  `TextInput`, `NumberField`, `Select`, `ComboBox`, `DatePicker`,
  `TimePicker`, `ColorPicker`, and forms (`Form`, `Field`).
- Layout and collections: `View`, `Scroll`, `VirtualList`, `Grid`,
  `LazyGrid`, `Splitter`, `DataGrid`, `FileTree`, `Dock`.
- Navigation and overlays: `Tabs`, `NavigationStack`,
  `AdaptiveNavigation`, `Popup`, `Modal`, `Sheet`, `Toast`, `Tooltip`,
  menus and a `CommandPalette`.
- Content: `Label`, `Image`, `Icon`, `Video`, `Document` (Markdown and
  HTML), QR codes, meters and skeleton placeholders.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/visoui/viso/blob/HEAD/LICENSE-APACHE) or [MIT license](https://github.com/visoui/viso/blob/HEAD/LICENSE-MIT) at your option.
