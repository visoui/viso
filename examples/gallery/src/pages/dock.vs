// A dock: panels in splits and tab groups, as an editor lays them out.

import gallery::Route
import kit::{FullPage, Sample, Readout, Note}

// What a panel of the editor shows: its name over a line about it.
component Pane {
    input name: String
    input about: String
    input tint: Color

    view {
        Column {
            width: fill
            height: fill
            gap: 4dp
            align: center
            justify: center
            background: tint
            semantics.merge: true
            Text(name) { font_size: 15sp; font_weight: semibold }
            Text(about) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

// The editor's layout: the files beside two files open in tabs over the
// console and problems, tabbed too, the outline at the end.
fn editor() -> DockLayout {
    DockLayout::split {
        axis: Axis::row,
        at: 0.22,
        first: DockLayout::tabs { panels: [0] },
        second: DockLayout::split {
            axis: Axis::row,
            at: 0.75,
            first: DockLayout::split {
                axis: Axis::column,
                at: 0.68,
                first: DockLayout::tabs { panels: [1, 2] },
                second: DockLayout::tabs { panels: [3, 4] },
            },
            second: DockLayout::tabs { panels: [5] },
        },
    }
}

// How many tab groups a layout has.
fn groups(l: DockLayout) -> I64 {
    match l {
        DockLayout::split { first, second, .. } => groups(first) + groups(second)
        DockLayout::tabs { .. } => 1
    }
}

export component DockPage {
    state layout = editor()
    state changes = 0

    view {
        FullPage {
            page: dock
            Sample {
                title: "An editor's panels"
                caption: "Dock {{ bind layout <=> layout }} lays its DockPanel children out in splits and tab groups. Drag a tab onto another group to join it, or near a group's edge to split it; drag a bar to resize; click a tab, or Enter and the arrows on it, to show its panel. Each change is reported with the layout after it, a DockLayout value the app can save and hand back."
                fills: true
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    Readout { label: "groups"; value: "{groups(layout)}" }
                    Readout { label: "changes"; value: "{changes}" }
                    Button("Reset") { on click { layout = editor() } }
                    Button("Gather") { on click { layout = DockLayout::tabs {} } }
                }
                Dock {
                    width: fill
                    height: fill
                    min_height: 360dp
                    label: "Editor"
                    bind layout <=> layout
                    on changed(e) { changes += 1 }
                    DockPanel("Files") {
                        Pane { name: "Files"; about: "src, assets"; tint: theme.colors.surface }
                    }
                    DockPanel("main.rs") {
                        Pane {
                            name: "main.rs"
                            about: "fn main() — drag a bar"
                            tint: theme.colors.background
                        }
                    }
                    DockPanel("lib.rs") {
                        Pane {
                            name: "lib.rs"
                            about: "pub mod widgets;"
                            tint: theme.colors.background
                        }
                    }
                    DockPanel("Console") {
                        Pane { name: "Console"; about: "cargo run"; tint: theme.colors.surface }
                    }
                    DockPanel("Problems") {
                        Pane { name: "Problems"; about: "No problems"; tint: theme.colors.surface }
                    }
                    DockPanel("Outline") {
                        Pane { name: "Outline"; about: "fn main"; tint: theme.colors.surface }
                    }
                }
            }
            Note {
                text: "The layout is the dock's two-way value: a panel it leaves out joins the first group, so DockLayout::tabs {{}} gathers them all."
            }
        }
    }
}
