// Animations started from code: a node's presented value moved toward a
// target or along keyframes, reported when it ends.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Tonal}

export component AnimationsPage {
    state spinning: Option<Animation> = None
    state ended = "none"
    state shakes = 0

    computed turning: Bool = match spinning {
        Some(_) => true
        None => false
    }

    action shake() {
        shakes += 1
        let _ = card.play({
            stops: [
                { at: 0.0, value: translate({ x: 0dp, y: 0dp }) },
                { at: 0.2, value: translate({ x: -12dp, y: 0dp }) },
                { at: 0.4, value: translate({ x: 10dp, y: 0dp }) },
                { at: 0.6, value: translate({ x: -6dp, y: 0dp }) },
                { at: 0.8, value: translate({ x: 3dp, y: 0dp }) },
                { at: 1.0, value: translate({ x: 0dp, y: 0dp }) },
            ],
            duration: 420ms,
        })
    }

    action spin() {
        match spinning {
            Some(a) => { a.cancel(); spinning = None }
            None => {
                spinning = Some(wheel.play({
                    stops: [
                        { at: 0.0, value: rotation(0deg) },
                        { at: 1.0, value: rotation(360deg) },
                    ],
                    duration: 1200ms,
                    repeat: forever,
                }))
            }
        }
    }

    view {
        Page {
            page: animations
            Sample {
                title: "Keyframes"
                caption: "A named node's play runs its presented value through keyframes: a shake for a wrong password. The model value never moves, so layout and hit testing stay where they were."
                Wrap {
                    gap: 16dp
                    row_gap: 16dp
                    align: center
                    Button("Shake") { styles: [Filled]; on click { shake() } }
                    node card: Column {
                        width: 220dp
                        gap: 8dp
                        padding: 14dp
                        corner_radius: 12dp
                        background: theme.colors.background
                        border: { width: 1dp, color: theme.colors.error }
                        on animation_end(e) { ended = if e.finished { "shake finished" } else { "shake cut short" } }
                        Text("Password") { font_size: 12sp; color: theme.colors.muted }
                        Text("••••••••") { font_size: 16sp }
                        Text("That is not it. Try again.") { font_size: 12sp; color: theme.colors.error }
                    }
                    Readout { label: "shakes"; value: "{shakes}" }
                }
            }
            Sample {
                title: "Forever, and cancelled"
                caption: "repeat: Repeat::forever runs until the handle is cancelled, finished, or replaced by a new animation on the same target; animation_end says which."
                Wrap {
                    gap: 16dp
                    row_gap: 16dp
                    align: center
                    Button(if turning { "Stop" } else { "Spin" }) { styles: [Tonal]; on click { spin() } }
                    node wheel: Stack {
                        width: 64dp
                        height: 64dp
                        corner_radius: 14dp
                        background: linear { angle: 90deg, colors: [#7048e8, #e64980] }
                        content_align: center
                        on animation_end(e) { ended = if e.finished { "spin finished" } else { "spin cancelled" } }
                        Text("↻") { color: #ffffff; font_size: 26sp }
                    }
                    Readout { label: "last end"; value: ended }
                }
            }
            Sample {
                title: "Toward a target"
                caption: "animate moves one presented value to a target with a transition's curve; when it ends the node shows its model value again, so a handler that wants to keep it writes state."
                node badge: Row {
                    gap: 10dp
                    align: center
                    padding: { start: 14dp, end: 14dp, top: 10dp, bottom: 10dp }
                    corner_radius: 20dp
                    background: #0ca6781f
                    Text("3 new messages") { color: #0ca678; font_weight: semibold }
                }
                Row {
                    gap: 10dp
                    Button("Pop") {
                        styles: [Outlined]
                        on click { let _ = badge.animate(scale(1.25), { duration: 160ms, easing: out_back }) }
                    }
                    Button("Fade") {
                        styles: [Outlined]
                        on click { let _ = badge.animate(opacity(0.2), { duration: 300ms }) }
                    }
                }
            }
        }
    }
}
