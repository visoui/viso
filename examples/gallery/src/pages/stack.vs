// Stack and Absolute: children layered in one box and aligned in it, and
// children placed by their insets from a container's edges.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Block, tint, Outlined}

fn spots() -> List<Alignment2D> {
    [top_start, top, top_end, start, center, end, bottom_start, bottom, bottom_end]
}

fn spot_name(at: I64) -> String {
    match at {
        0 => "top_start"
        1 => "top"
        2 => "top_end"
        3 => "start"
        4 => "center"
        5 => "end"
        6 => "bottom_start"
        7 => "bottom"
        _ => "bottom_end"
    }
}

export component StackPage {
    state spot: I64 = 4
    state front: I64 = 2

    computed align_to: Alignment2D = match spots().get(spot) {
        Some(a) => a
        None => center
    }

    view {
        Page {
            page: stack
            Sample {
                title: "Content alignment"
                caption: "A Stack lays its children over each other in one box as big as the biggest; content_align places them in it. Pick a spot on the pad."
                Wrap {
                    gap: 20dp
                    row_gap: 20dp
                    align: center
                    Grid {
                        width: 120dp
                        height: 120dp
                        columns: [fr(1.0), fr(1.0), fr(1.0)]
                        rows: [fr(1.0), fr(1.0), fr(1.0)]
                        column_gap: 4dp
                        row_gap: 4dp
                        for at in [0, 1, 2, 3, 4, 5, 6, 7, 8] key at {
                            Stack {
                                width: fill
                                height: fill
                                corner_radius: 6dp
                                background: if at == spot { theme.colors.primary } else { theme.colors.background }
                                border: { width: 1dp, color: theme.colors.outline }
                                focusable: true
                                cursor: pointer
                                semantics.role: radio
                                semantics.label: spot_name(at)
                                on click { spot = at }
                            }
                        }
                    }
                    Stack {
                        width: 240dp
                        height: 150dp
                        padding: 10dp
                        corner_radius: 12dp
                        background: theme.colors.background
                        border: { width: 1dp, color: theme.colors.outline }
                        content_align: align_to
                        Block { label: "Child"; hue: 1 }
                    }
                    Readout { label: "content_align"; value: spot_name(spot) }
                }
            }
            Sample {
                title: "Layers and per-child alignment"
                caption: "stack.align places one child on its own; stack.layer orders the painting without changing the reading or focus order. Bring a card to the front."
                Row {
                    gap: 8dp
                    Button("Blue to front") { styles: [Outlined]; on click { front = 0 } }
                    Button("Violet to front") { styles: [Outlined]; on click { front = 1 } }
                    Button("Green to front") { styles: [Outlined]; on click { front = 2 } }
                }
                Stack {
                    width: 300dp
                    height: 160dp
                    Column { width: 160dp; height: 100dp; corner_radius: 12dp; background: tint(0); shadow: { y: 4dp, blur: 12dp, color: #00000033 }; stack.align: top_start; stack.layer: if front == 0 { 1 } else { 0 } }
                    Column { width: 160dp; height: 100dp; corner_radius: 12dp; background: tint(1); shadow: { y: 4dp, blur: 12dp, color: #00000033 }; stack.align: center; stack.layer: if front == 1 { 1 } else { 0 } }
                    Column { width: 160dp; height: 100dp; corner_radius: 12dp; background: tint(2); shadow: { y: 4dp, blur: 12dp, color: #00000033 }; stack.align: bottom_end; stack.layer: if front == 2 { 1 } else { 0 } }
                }
            }
            Sample {
                title: "A badge on an avatar"
                caption: "The usual use: a status dot and a count at the corners of a picture, by stack.align."
                Row {
                    gap: 24dp
                    Stack {
                        Avatar { name: "Grace Hopper"; width: 56dp; height: 56dp }
                        Column {
                            width: 14dp
                            height: 14dp
                            corner_radius: 7dp
                            background: #2f9e44
                            border: { width: 2dp, color: theme.colors.surface }
                            stack.align: bottom_end
                        }
                    }
                    Stack {
                        Avatar { name: "Alan Turing"; width: 56dp; height: 56dp }
                        Badge { count: 7; stack.align: top_end }
                    }
                }
            }
            Sample {
                title: "Absolute"
                caption: "An Absolute container places each child by absolute.top, bottom, start and end from its content box; a child given both sides of an axis stretches between them. Its children do not size it."
                Absolute {
                    width: fill
                    height: 180dp
                    corner_radius: 12dp
                    background: theme.colors.background
                    border: { width: 1dp, color: theme.colors.outline }
                    Block { label: "top 12, start 12"; hue: 0; absolute.top: 12dp; absolute.start: 12dp }
                    Block { label: "top 12, end 12"; hue: 1; absolute.top: 12dp; absolute.end: 12dp }
                    Block { label: "bottom 12, start 30%"; hue: 2; absolute.bottom: 12dp; absolute.start: 30% }
                    Stack {
                        height: 32dp
                        corner_radius: 8dp
                        background: #f08c0040
                        border: { width: 1dp, color: #f08c00 }
                        content_align: center
                        absolute.start: 25%
                        absolute.end: 25%
                        absolute.top: 74dp
                        Text("start 25%, end 25%: stretched") { font_size: 12sp }
                    }
                }
            }
        }
    }
}
