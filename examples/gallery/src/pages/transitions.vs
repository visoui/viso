// Transitions: a property that changes eases to its new value over a
// duration, along a curve, or springs there.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined}

fn curve(at: U32) -> Easing {
    match at {
        0 => Easing::linear
        1 => Easing::ease_in_out
        2 => Easing::out_back
        3 => Easing::out_bounce
        4 => Easing::out_elastic
        _ => Easing::spring(170.0, 12.0, 1.0)
    }
}

export component TransitionsPage {
    state there = false
    state curve_at: U32 = 1
    state lit = false
    state big = false

    view {
        Page {
            page: Route::transitions
            Sample {
                title: "Easing"
                caption: "transition.translate eases the puck to its new place; the curve maps time to progress: linear, ease_in_out, out_back, out_bounce, out_elastic or a spring. back and elastic overshoot and come back; a spring ignores the duration and keeps its velocity if it is turned mid-way. Click twice quickly to see it retarget."
                Wrap {
                    gap: 12dp
                    row_gap: 12dp
                    align: Align::center
                    Button(if there { "Back" } else { "Move" }) { styles: [Filled]; on click { there = !there } }
                    SegmentedControl {
                        width: 480dp
                        max_width: 100%
                        semantics.label: "Curve"
                        bind selected <=> curve_at
                        Text("linear")
                        Text("ease")
                        Text("back")
                        Text("bounce")
                        Text("elastic")
                        Text("spring")
                    }
                }
                Stack {
                    width: fill
                    height: 72dp
                    padding: 8dp
                    corner_radius: 12dp
                    background: theme.colors.background
                    Stack {
                        width: 56dp
                        height: 56dp
                        corner_radius: 28dp
                        background: theme.colors.primary
                        translate: Offset { x: if there { 520dp } else { 0dp }, y: 0dp }
                        transition.translate: Transition { duration: 700ms, easing: curve(curve_at) }
                    }
                }
            }
            Sample {
                title: "Color, size, shape and opacity"
                caption: "background and color blend in linear light; width and height move between fixed sizes, laying out each frame; corner_radius, scale, rotation and opacity animate without layout."
                Row {
                    gap: 12dp
                    Button("Light up") { styles: [Outlined]; on click { lit = !lit } }
                    Button("Grow") { styles: [Outlined]; on click { big = !big } }
                }
                Row {
                    height: 170dp
                    gap: 24dp
                    align: Align::center
                    Stack {
                        width: 120dp
                        height: 120dp
                        corner_radius: if lit { 60dp } else { 12dp }
                        background: if lit { #f08c00 } else { #3b6cf0 }
                        rotation: if lit { 45deg } else { 0deg }
                        transition.background: Transition { duration: 400ms }
                        transition.corner_radius: Transition { duration: 400ms, easing: Easing::out_back }
                        transition.rotation: Transition { duration: 500ms, easing: Easing::ease_in_out }
                    }
                    Stack {
                        width: if big { 160dp } else { 80dp }
                        height: if big { 160dp } else { 80dp }
                        corner_radius: 16dp
                        background: #0ca678
                        opacity: if big { 1.0 } else { 0.5 }
                        transition.width: Transition { duration: 350ms, easing: Easing::out_cubic }
                        transition.height: Transition { duration: 350ms, easing: Easing::out_cubic }
                        transition.opacity: Transition { duration: 350ms }
                    }
                    Text(if lit { "Lit" } else { "Dim" }) {
                        font_size: 28sp
                        font_weight: FontWeight::bold
                        color: if lit { #f08c00 } else { theme.colors.muted }
                        transition.color: Transition { duration: 400ms }
                    }
                }
            }
            Note { text: "Styles animate too: a when hover or when pressed that changes a property with a transition eases in and out, as the buttons of the Buttons page do." }
        }
    }
}
