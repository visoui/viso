// Adaptive layout: the size class of the room a view has, a scope that
// classifies a box by its own width, and a list beside its detail when
// there is room for both.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block}

fn class_name(c: SizeClass) -> String {
    match c {
        SizeClass::Compact => "Compact"
        SizeClass::Medium => "Medium"
        SizeClass::Expanded => "Expanded"
    }
}

// What a box shows for the size class it is in: a different structure for
// each, as a shell picks its navigation.
component Shelf {
    view {
        Column {
            width: fill
            gap: 8dp
            Readout { label: "env.size_class here"; value: class_name(env.size_class) }
            match env.size_class {
                SizeClass::Compact => {
                    Column {
                        width: fill
                        gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true }
                    }
                }
                SizeClass::Medium => {
                    Grid {
                        width: fill
                        height: Sizing::fit
                        columns: [Track::fr(1.0), Track::fr(1.0)]
                        column_gap: 6dp
                        row_gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true; grid.column_span: 2 }
                    }
                }
                SizeClass::Expanded => {
                    Row {
                        width: fill
                        gap: 6dp
                        Block { label: "One"; hue: 0; fills: true }
                        Block { label: "Two"; hue: 1; fills: true }
                        Block { label: "Three"; hue: 2; fills: true }
                    }
                }
            }
        }
    }
}

export component AdaptivePage {
    state room: F32 = 520.0

    view {
        Page {
            page: Route::adaptive
            Sample {
                title: "The window's size class"
                caption: "env.size_class is Compact, Medium or Expanded by the width the view has; a match on it switches structure, and the structure stays while the width moves within one class. This gallery's shell uses it to trade the sidebar for a list."
                Readout { label: "this page"; value: class_name(env.size_class) }
            }
            Sample {
                title: "A scope of its own"
                caption: "An AdaptiveScope classifies by its own incoming width, not the window's, so a panel adapts to the room it is given. Drag the slider to resize the box: one column, then two, then a row."
                Row {
                    width: fill
                    gap: 12dp
                    align: Align::center
                    Text("Width")
                    Slider { width: fill; max_width: 320dp; min: 240.0; max: 900.0; semantics.label: "Box width"; bind value <=> room }
                    Readout { label: "box"; value: "{room as I64}dp" }
                }
                AdaptiveScope {
                    width: Sizing::fixed(room * 1dp)
                    max_width: 100%
                    padding: 10dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    border: Border { width: 1dp, color: theme.colors.outline }
                    Shelf {}
                }
            }
            Sample {
                title: "Adaptive split"
                caption: "A list beside its detail when the box is wide; the list alone, the detail pushed over it, when it is narrow. A Rust widget, shown through the samples package."
                AdaptiveSplitSample { width: fill; height: 320dp }
            }
            Sample {
                title: "Adaptive navigation"
                caption: "Destinations in a bottom bar when compact, a rail when medium, a drawer when expanded, by the box's size class."
                AdaptiveNavigationSample { width: fill; height: 300dp }
            }
        }
    }
}
