// Splitters: two panes and a bar between them that the pointer or the keys
// move.

import gallery::Route
import kit::{Page, Sample, Readout, one_place}

// A pane named `name`, a line about it under the name.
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
            semantics.role: region
            semantics.label: name
            Text(name) { font_size: 15sp; font_weight: semibold }
            Text(about) { font_size: 12sp; color: theme.colors.muted }
        }
    }
}

// A rounded frame round a splitter.
component Framed {
    view {
        Column {
            width: fill
            padding: 1dp
            corner_radius: 10dp
            border: { width: 1dp, color: theme.colors.outline }
            clip: true
            slot
        }
    }
}

// Where a bar stands, as its readout says it.
fn place(at: SplitAt) -> String {
    match at {
        SplitAt::fraction(f) => one_place((f * 100.0) as F64) + "%",
        SplitAt::start(d) => one_place((d / 1dp) as F64) + "dp from the start",
        SplitAt::end(d) => one_place((d / 1dp) as F64) + "dp from the end",
    }
}

export component SplitterPage {
    state across: SplitAt = SplitAt::fraction(0.35)
    state down: SplitAt = SplitAt::end(120dp)

    view {
        Page {
            page: splitter
            Sample {
                title: "Side by side"
                caption: "A Splitter's two children are its panes, and the bar between them moves under the pointer, the grab point held; focus it for the arrows (Shift a bigger step), Home and End, and Enter to fold the sidebar. Neither pane goes below its minimum. Its at is a share of the room here, so both panes grow with the window."
                Framed {
                    Splitter {
                        width: fill
                        height: 240dp
                        label: "Sidebar and content"
                        bind at <=> across
                        min_lead: 80dp
                        min_trail: 120dp
                        Pane { name: "Sidebar"; about: "Drag the bar"; tint: theme.colors.surface }
                        Pane { name: "Content"; about: "It takes the rest of the room"; tint: theme.colors.background }
                    }
                }
                Readout { label: "split at"; value: place(across) }
            }
            Sample {
                title: "One over the other"
                caption: "axis: column stacks the panes. SplitAt::end pins the trailing pane: the console keeps its height as the window resizes, and the editor takes the rest."
                Framed {
                    Splitter {
                        width: fill
                        height: 300dp
                        axis: column
                        label: "Editor and console"
                        bind at <=> down
                        min_lead: 80dp
                        min_trail: 60dp
                        Pane { name: "Editor"; about: "Drag the bar up or down"; tint: theme.colors.background }
                        Pane { name: "Console"; about: "Keeps its height"; tint: theme.colors.surface }
                    }
                }
                Readout { label: "console"; value: place(down) }
            }
        }
    }
}
