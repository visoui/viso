// Row, Column and Flex: how a line of children shares its main axis, sits
// on its cross axis, and splits the room left over by weight.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block}

fn justify_of(at: U32) -> Justify {
    match at {
        0 => Justify::start
        1 => Justify::center
        _ => Justify::end
    }
}

fn align_of(at: U32) -> Align {
    match at {
        0 => Align::start
        1 => Align::center
        2 => Align::end
        _ => Align::stretch
    }
}

export component FlexPage {
    state justify_at: U32 = 0
    state align_at: U32 = 1
    state spacing: F32 = 8.0
    state column = false

    view {
        Page {
            page: Route::flex
            Sample {
                title: "Justify"
                caption: "justify places the children along the main axis as a group: at its start, center or end. In a right-to-left layout start is the right."
                SegmentedControl {
                    width: 260dp
                    max_width: 100%
                    semantics.label: "Justify"
                    bind selected <=> justify_at
                    Text("Start")
                    Text("Center")
                    Text("End")
                }
                Row {
                    width: fill
                    gap: 8dp
                    padding: 8dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    justify: justify_of(justify_at)
                    Block { label: "One"; hue: 0 }
                    Block { label: "Two"; hue: 1 }
                    Block { label: "Three"; hue: 2 }
                }
            }
            Sample {
                title: "Align"
                caption: "align sits each child on the cross axis; stretch pulls the children whose cross size is fit to the line's."
                SegmentedControl {
                    width: 340dp
                    max_width: 100%
                    semantics.label: "Align"
                    bind selected <=> align_at
                    Text("Start")
                    Text("Center")
                    Text("End")
                    Text("Stretch")
                }
                Row {
                    width: fill
                    height: 120dp
                    gap: 8dp
                    padding: 8dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    align: align_of(align_at)
                    Block { label: "Short"; hue: 0 }
                    Column {
                        padding: EdgeInsets { top: 20dp, bottom: 20dp }
                        corner_radius: 8dp
                        background: tint_tall()
                        Block { label: "Tall"; hue: 1 }
                    }
                    Block { label: "Short"; hue: 2 }
                }
            }
            Sample {
                title: "Gap and axis"
                caption: "gap spaces neighbours; a Flex takes its axis from a value, so one container lays out as a row or a column."
                Row {
                    width: fill
                    gap: 12dp
                    align: Align::center
                    Text("Gap")
                    Slider { width: 200dp; min: 0.0; max: 32.0; step: Option::Some(2.0); semantics.label: "Gap"; bind value <=> spacing }
                    Readout { label: "gap"; value: "{spacing as I64}dp" }
                    CheckBox("Column") { bind checked <=> column }
                }
                Flex {
                    axis: if column { Axis::column } else { Axis::row }
                    gap: spacing * 1dp
                    padding: 8dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    Block { label: "A"; hue: 3 }
                    Block { label: "B"; hue: 4 }
                    Block { label: "C"; hue: 5 }
                    Block { label: "D"; hue: 0 }
                }
            }
            Sample {
                title: "Fill by weight"
                caption: "width: fill takes a share of the room left over; fill {{ weight: 2.0 }} takes twice the share. Fixed and fit children keep their size first."
                Row {
                    width: fill
                    gap: 8dp
                    padding: 8dp
                    corner_radius: 10dp
                    background: theme.colors.background
                    Stack { width: 80dp; height: 40dp; corner_radius: 8dp; background: #868e96; content_align: Alignment2D::center; Text("80dp") { color: #ffffff; font_size: 12sp } }
                    Stack { width: fill; height: 40dp; corner_radius: 8dp; background: #3b6cf0; content_align: Alignment2D::center; Text("fill") { color: #ffffff; font_size: 12sp } }
                    Stack { width: Sizing::fill { weight: 2.0 }; height: 40dp; corner_radius: 8dp; background: #7048e8; content_align: Alignment2D::center; Text("fill × 2") { color: #ffffff; font_size: 12sp } }
                    Stack { width: 25%; height: 40dp; corner_radius: 8dp; background: #0ca678; content_align: Alignment2D::center; Text("25%") { color: #ffffff; font_size: 12sp } }
                }
                Note { text: "A percentage is of the parent's content box, not of the room left over: 25% here is a quarter of the row." }
            }
        }
    }
}

fn tint_tall() -> Color {
    #7048e833
}
