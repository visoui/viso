// Animation: a `transition` on a property eases it to each new value state
// gives it, over a duration and along a curve; `play` on a named node runs
// its presented value through keyframes, leaving layout and hit testing
// where they were. Both stay off the layout path: a moving node marks only
// its transform.

export component Motion {
    state there = false
    state shakes = 0

    action shake() {
        shakes += 1
        let _ = card.play({
            stops: [
                { at: 0.0, value: translate({ x: 0dp, y: 0dp }) },
                { at: 0.25, value: translate({ x: -12dp, y: 0dp }) },
                { at: 0.5, value: translate({ x: 10dp, y: 0dp }) },
                { at: 0.75, value: translate({ x: -5dp, y: 0dp }) },
                { at: 1.0, value: translate({ x: 0dp, y: 0dp }) },
            ],
            duration: 400ms,
        })
    }

    view {
        Column {
            width: fill
            height: fill
            padding: 24dp
            gap: 16dp
            Row {
                gap: 10dp
                Button(if there { "Back" } else { "Move" }) { on click { there = !there } }
                Button("Shake") { on click { shake() } }
            }
            Stack {
                width: fill
                height: 64dp
                Stack {
                    width: 48dp
                    height: 48dp
                    corner_radius: 24dp
                    background: theme.colors.primary
                    translate: { x: if there { 360dp } else { 0dp }, y: 8dp }
                    transition.translate: { duration: 300ms, easing: ease_in_out }
                    semantics.role: image
                    semantics.label: if there { "Puck, right" } else { "Puck, left" }
                }
            }
            node card: Column {
                width: 220dp
                padding: 16dp
                corner_radius: 12dp
                background: theme.colors.surface
                border: { width: 1dp, color: theme.colors.outline }
                Text("Shaken {shakes} times")
            }
        }
    }
}
