// Toasts and tooltips: a notice that shows for a moment at the bottom, and
// labels that show under the pointer.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Filled, Tonal, Outlined}

export component NoticesPage {
    state message = ""
    state showing = false
    state undone = 0
    state shown = 0

    task wait() -> I64 {
        await time::sleep(3000ms)
        0
    }

    // Shows `text` in the toast for three seconds; a new one restarts the
    // three.
    action notify(text: String) {
        message = text
        showing = true
        shown += 1
        start wait() as timer {
            policy = [TaskPolicy::keep_latest]
            success (_n) { showing = false }
        }
    }

    view {
        Stack {
            width: fill
            height: fill
            Page {
                page: notices
                Sample {
                    title: "Toast"
                    caption: "A Toast is a layer at the bottom of the window that does not take the focus or close itself: a task closes this one after three seconds, and a new notice restarts the wait. Its content is announced politely."
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Archive a message") { styles: [Filled]; on click { notify("Message archived") } }
                        Button("Save a draft") { styles: [Tonal]; on click { notify("Draft saved") } }
                        Readout { label: "shown"; value: "{shown}" }
                        Readout { label: "undone"; value: "{undone}" }
                    }
                }
                Sample {
                    title: "Tooltips"
                    caption: "A Tooltip says its text by its content after the pointer rests on it, at once along a row of them, or while the focus is in it by keyboard; it moves to stay on screen and is the content's description to assistive tech."
                    Row {
                        gap: 4dp
                        padding: 4dp
                        corner_radius: 10dp
                        background: theme.colors.surface
                        border: { width: 1dp, color: theme.colors.outline }
                        semantics.role: group
                        semantics.label: "Formatting"
                        Tooltip("Bold (⌘B)") { Button("B") {} }
                        Tooltip("Italic (⌘I)") { Button("I") {} }
                        Tooltip("Underline (⌘U)") { Button("U") {} }
                        Tooltip("Insert a link") { Button("Link") {} }
                    }
                }
            }

            Toast {
                open: showing
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: center
                    margin: { bottom: 28dp }
                    padding: { start: 18dp, end: 10dp, top: 10dp, bottom: 10dp }
                    corner_radius: 12dp
                    background: #1f2328
                    shadow: { y: 6dp, blur: 20dp, color: #00000040 }
                    semantics.role: status
                    semantics.label: message
                    Text(message) { color: #ffffff; font_size: 14sp }
                    Button("Undo") {
                        color: #8fb0ff
                        background: #00000000
                        font_weight: semibold
                        on click { undone += 1; showing = false }
                    }
                }
            }
        }
    }
}
