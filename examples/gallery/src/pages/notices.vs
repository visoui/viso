// Notices: a toast that shows for a moment at the bottom, banners in the
// page's flow, an empty view's state, and labels that show under the
// pointer, and a tour that walks through a page.

import gallery::Route
import viso::time
import kit::{Page, Sample, Readout, Filled, Tonal, Outlined}

export component NoticesPage {
    state message = ""
    state showing = false
    state undone = 0
    state shown = 0
    state update_open = true
    state installs = 0
    state walk: Option<U32> = None
    state walked = 0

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
                Sample {
                    title: "Tour"
                    caption: "A Tour walks someone through a page: each TourStep in it, in reading order, explains what it holds in a bubble beside it, with Back, Next and Skip, or the arrows and Escape. Its step names the step shown, none while the walk is not running, and Done on the last reports ended."
                    Tour {
                        bind step <=> walk
                        on ended { walked += 1 }
                        Row {
                            gap: 8dp
                            align: center
                            TourStep("Find anything") {
                                text: "Search messages, people and files from here."
                                Button("Search") { styles: [Outlined] }
                            }
                            TourStep("Write a message") {
                                text: "Start a new conversation."
                                Button("Compose") { styles: [Tonal] }
                            }
                            TourStep("Your account") {
                                text: "Settings, devices and signing out."
                                Button("Profile") { styles: [Outlined] }
                            }
                        }
                    }
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Start the tour") { styles: [Filled]; on click { walk = Some(0) } }
                        Readout { label: "finished"; value: "{walked}" }
                    }
                }
                Sample {
                    title: "Banner"
                    caption: "A Banner is a strip in the page's flow, tinted by its tone: a title, a message, an action and a close button. It is announced as status, at once when it warns or reports an error. Its close button reports removed, and the page takes it away."
                    if update_open {
                        Banner("Update available") {
                            width: fill
                            height: fit
                            message: "Version 2.4 is ready to install."
                            action: "Install"
                            dismissible: true
                            on triggered { installs += 1; notify("Installing the update") }
                            on removed { update_open = false }
                        }
                    }
                    Banner("Backup complete") {
                        width: fill
                        height: fit
                        message: "All 1,204 files were copied."
                        tone: success
                    }
                    Banner("Storage almost full") {
                        width: fill
                        height: fit
                        message: "Less than 1 GB is left on this disk."
                        tone: warning
                    }
                    Banner("Payment failed") {
                        width: fill
                        height: fit
                        message: "The card was declined."
                        tone: error
                        action: "Retry"
                        on triggered { notify("Trying the card again") }
                    }
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Show the update again") { styles: [Outlined]; on click { update_open = true } }
                        Readout { label: "installs"; value: "{installs}" }
                    }
                }
                Sample {
                    title: "Empty state"
                    caption: "An EmptyState fills a view that has nothing to show: a large glyph, a title, a line on why, and the action that fills it."
                    Column {
                        width: fill
                        height: 280dp
                        corner_radius: 12dp
                        border: { width: 1dp, color: theme.colors.outline }
                        EmptyState("No messages") {
                            width: fill
                            height: fill
                            glyph: "@"
                            message: "Messages you receive show up here."
                            action: "Write one"
                            on triggered { notify("A new message") }
                        }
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
