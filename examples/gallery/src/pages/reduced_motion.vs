// Reduced motion: the system setting that skips motion that is only
// decoration, and keeps motion that carries meaning.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled}

export component ReducedMotionPage {
    state there = false

    view {
        Page {
            page: Route::reduced_motion
            Sample {
                title: "The setting"
                caption: "env.reduced_motion follows the system's reduce-motion setting: macOS and iOS accessibility, Android's animation scale, Windows client-area animations, GNOME's enable-animations, the web's prefers-reduced-motion. Turn it on there and come back."
                Readout { label: "env.reduced_motion"; value: "{env.reduced_motion}" }
            }
            Sample {
                title: "Instant or kept"
                caption: "Every transition and keyframe track says what reduced motion does to it. instant, the default, lands on the end value at once and still reports the end; keep plays it anyway, for motion that tells the user something."
                Button(if there { "Back" } else { "Move both" }) { styles: [Filled]; on click { there = !there } }
                Column {
                    width: fill
                    gap: 10dp
                    padding: 10dp
                    corner_radius: 12dp
                    background: theme.colors.background
                    Row {
                        width: fill
                        gap: 12dp
                        align: Align::center
                        Text("instant") { width: 70dp; font_size: 12sp; color: theme.colors.muted }
                        Stack {
                            width: 40dp
                            height: 40dp
                            corner_radius: 20dp
                            background: #3b6cf0
                            translate: Offset { x: if there { 400dp } else { 0dp }, y: 0dp }
                            transition.translate: Transition { duration: 900ms, easing: Easing::ease_in_out }
                        }
                    }
                    Row {
                        width: fill
                        gap: 12dp
                        align: Align::center
                        Text("keep") { width: 70dp; font_size: 12sp; color: theme.colors.muted }
                        Stack {
                            width: 40dp
                            height: 40dp
                            corner_radius: 20dp
                            background: #e64980
                            translate: Offset { x: if there { 400dp } else { 0dp }, y: 0dp }
                            transition.translate: Transition { duration: 900ms, easing: Easing::ease_in_out, reduced: ReducedMotion::keep }
                        }
                    }
                }
            }
            Sample {
                title: "What the framework does for you"
                caption: "With the setting on, page turns cross-fade instead of sliding, sheets and swipe rows land without springing, ripples fill at once, scrolls jump instead of gliding, and progress indicators keep moving, because their motion is the information."
                Wrap {
                    gap: 18dp
                    row_gap: 18dp
                    align: Align::center
                    ProgressRing { label: "Still moving" }
                    Spinner { label: "Still moving" }
                    Text("These keep moving either way.") { color: theme.colors.muted }
                }
            }
            Note { text: "An app cannot turn the setting on for itself: it belongs to the user. The gallery's tests turn it on for the window they drive, so each click settles in a frame." }
        }
    }
}
