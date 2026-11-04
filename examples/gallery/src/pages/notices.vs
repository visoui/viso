// Toasts and tooltips: a notice that shows for a moment at the bottom, and
// labels that show under the pointer.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Note, Filled, Tonal, Outlined}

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
                page: Route::notices
                Sample {
                    title: "Toast"
                    caption: "A Toast is a layer at the bottom of the window that does not take the focus or close itself: a task closes this one after three seconds, and a new notice restarts the wait. Its content is announced politely."
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: Align::center
                        Button("Archive a message") { styles: [Filled]; on click { notify("Message archived") } }
                        Button("Save a draft") { styles: [Tonal]; on click { notify("Draft saved") } }
                        Readout { label: "shown"; value: "{shown}" }
                        Readout { label: "undone"; value: "{undone}" }
                    }
                }
                Sample {
                    title: "Tooltips"
                    caption: "A tooltip shows a node's label after the pointer rests on it, or at once while the focus is on it by keyboard; it moves to stay on screen and is the node's description to assistive tech."
                    TooltipSample {}
                }
                Note { text: "Tooltips are a Rust widget in viso::widgets, shown through the samples package." }
            }

            Toast {
                open: showing
                Wrap {
                    gap: 14dp
                    row_gap: 14dp
                    align: Align::center
                    margin: EdgeInsets { bottom: 28dp }
                    padding: EdgeInsets { start: 18dp, end: 10dp, top: 10dp, bottom: 10dp }
                    corner_radius: 12dp
                    background: #1f2328
                    shadow: Shadow { y: 6dp, blur: 20dp, color: #00000040 }
                    semantics.role: Role::status
                    semantics.label: message
                    Text(message) { color: #ffffff; font_size: 14sp }
                    Button("Undo") {
                        color: #8fb0ff
                        background: #00000000
                        font_weight: FontWeight::semibold
                        on click { undone += 1; showing = false }
                    }
                }
            }
        }
    }
}
