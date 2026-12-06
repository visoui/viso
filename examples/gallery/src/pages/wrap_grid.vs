// Wrap and Grid: rows that wrap when they run out of room, and track grids
// with spans, named areas and as many columns as fit.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block, tint}

fn tags() -> List<String> {
    ["layout", "gpu", "text", "input", "accessibility", "animation", "i18n", "themes", "virtual lists", "hot reload", "shaders", "images", "video", "gestures"]
}

// A cell of a grid sample: a tinted box with its name.
component Cell {
    input label: String
    input hue: I64

    view {
        Stack {
            width: fill
            height: fill
            min_height: 44dp
            content_align: center
            corner_radius: 8dp
            background: tint(hue)
            Text(label) { font_size: 13sp; font_weight: semibold; color: #ffffff }
        }
    }
}

export component WrapGridPage {
    state centered = false

    view {
        Page {
            page: wrap_grid
            Sample {
                title: "Wrap"
                caption: "A Wrap lays its children along a line and starts another when the next does not fit; gap spaces a line's children, row_gap the lines. Resize the window to watch it rewrap."
                CheckBox("Center each line") { bind checked <=> centered }
                Wrap {
                    width: fill
                    gap: 8dp
                    row_gap: 8dp
                    justify: if centered { center } else { start }
                    for tag in tags() key tag {
                        Row {
                            padding: { start: 12dp, end: 12dp, top: 6dp, bottom: 6dp }
                            corner_radius: 16dp
                            background: theme.colors.background
                            border: { width: 1dp, color: theme.colors.outline }
                            Text(tag) { font_size: 13sp }
                        }
                    }
                }
            }
            Sample {
                title: "Tracks and spans"
                caption: "columns lists the tracks: a fixed 120dp, then fr shares of the rest. A child spans tracks with grid.column_span and grid.row_span, and is placed with grid.column and grid.row."
                Grid {
                    width: fill
                    height: fit
                    columns: [fixed(120dp), fr(1.0), fr(2.0)]
                    auto_rows: fixed(52dp)
                    column_gap: 8dp
                    row_gap: 8dp
                    Cell { label: "120dp"; hue: 0 }
                    Cell { label: "1fr"; hue: 1 }
                    Cell { label: "2fr"; hue: 2 }
                    Cell { label: "spans two rows"; hue: 3; grid.row_span: 2 }
                    Cell { label: "spans two columns"; hue: 4; grid.column_span: 2 }
                    Cell { label: "column 2"; hue: 5; grid.column: 2 }
                    Cell { label: "column 1"; hue: 0; grid.column: 1; grid.row: 2 }
                }
            }
            Sample {
                title: "Named areas"
                caption: "areas draws the layout as text, one string a row; grid.area puts a child in the cells a name covers. The names resolve when the view compiles."
                Grid {
                    width: fill
                    height: 220dp
                    columns: [fixed(140dp), fr(1.0)]
                    rows: [fixed(48dp), fr(1.0), fixed(40dp)]
                    areas: ["header header", "sidebar main", "footer footer"]
                    column_gap: 8dp
                    row_gap: 8dp
                    Cell { label: "header"; hue: 0; grid.area: "header" }
                    Cell { label: "sidebar"; hue: 1; grid.area: "sidebar" }
                    Cell { label: "main"; hue: 2; grid.area: "main" }
                    Cell { label: "footer"; hue: 5; grid.area: "footer" }
                }
            }
            Sample {
                title: "Adaptive columns"
                caption: "adaptive_columns takes as many columns as fit, each at least min wide and sharing what is left: four on a wide window, one on a phone."
                Grid {
                    width: fill
                    height: fit
                    adaptive_columns: { min: 150dp }
                    auto_rows: fixed(64dp)
                    column_gap: 8dp
                    row_gap: 8dp
                    for i in [1, 2, 3, 4, 5, 6, 7, 8] key i {
                        Cell { label: "Item {i}"; hue: i }
                    }
                }
            }
        }
    }
}
