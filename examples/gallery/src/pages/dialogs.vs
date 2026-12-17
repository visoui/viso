// Dialogs in a line, then modals and sheets: layers over the window that
// take the focus, trap Tab and give the focus back when they close.

import gallery::Route
import viso::dialog
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Tonal, Field}

fn edge_name(at: U32) -> String {
    match at {
        0 => "bottom"
        1 => "trailing"
        _ => "top"
    }
}

export component DialogsPage {
    state confirm = false
    state answer = "none"
    state rename = false
    state name = "Holiday photos"
    state sheet = false
    state detent: U32 = 0
    state side = false
    state banner = false
    state asked = "none"

    task ask_delete() -> Bool {
        await dialog::confirm({
            title: "Delete the album?"
            message: "Its 128 photos move to the trash."
            action: "Delete"
            destructive: true
        })
    }
    task ask_photo() -> I64 {
        await dialog::action_sheet({
            title: "Profile photo"
            options: ["Take Photo", "Choose from Library", "Remove Photo"]
            destructive: Some(2)
        }) ?? -1
    }
    task tell_saved() -> Bool {
        await dialog::alert({ title: "Saved", message: "The album is backed up." })
        true
    }

    view {
        Stack {
            width: fill
            height: fill
            Page {
                page: dialogs
                Sample {
                    title: "In a line"
                    caption: "viso::dialog asks in a line: a task awaits alert, confirm or action_sheet with a record of what to show, and each platform draws it its way. confirm finishes with whether the action was taken, action_sheet with the index of the option picked, none when cancelled; one dialog shows at a time."
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Confirm") {
                            styles: [Filled]
                            on click { start ask_delete() { success(yes) { asked = if yes { "deleted" } else { "kept" } } } }
                        }
                        Button("Action sheet") {
                            styles: [Tonal]
                            on click {
                                start ask_photo() {
                                    success(i) { asked = if i < 0 { "cancelled" } else { "option {i}" } }
                                }
                            }
                        }
                        Button("Alert") {
                            styles: [Outlined]
                            on click { start tell_saved() { success(_ok) { asked = "told" } } }
                        }
                        Readout { label: "asked"; value: asked }
                    }
                }
                Sample {
                    title: "Modal"
                    caption: "A Modal is a layer over the window's content: a dim scrim, its content centered. It moves the focus inside and keeps Tab there; Escape or a click on the scrim asks to close it, and bind open closes it then."
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Delete the album…") { styles: [Filled]; on click { confirm = true } }
                        Button("Rename…") { styles: [Outlined]; on click { rename = true } }
                        Readout { label: "answer"; value: answer }
                    }
                }
                Sample {
                    title: "Sheet"
                    caption: "A Sheet's first child is its panel, slid in from its edge to a detent: 40% or 90% of the window here. Drag the grabber between them or down to close; a fling picks the detent it heads for."
                    Wrap {
                        gap: 10dp
                        row_gap: 10dp
                        align: center
                        Button("Open the sheet") { styles: [Filled]; on click { detent = 0; sheet = true } }
                        Button("Side panel") { styles: [Tonal]; on click { side = true } }
                        Button("Top banner") { styles: [Outlined]; on click { banner = true } }
                        Readout { label: "detent"; value: "{detent}" }
                    }
                }
                Note { text: "Layers draw over everything but stay where they are written: they keep their owner, handlers and place in the reading order. Write them outside a scroll, as this page does." }
            }

            Modal {
                bind open <=> confirm
                Column {
                    width: 360dp
                    max_width: 90%
                    gap: 12dp
                    padding: 22dp
                    corner_radius: 16dp
                    background: theme.colors.surface
                    shadow: { y: 12dp, blur: 40dp, color: #00000040 }
                    semantics.role: dialog
                    semantics.label: "Delete the album?"
                    Text("Delete the album?") { font_size: 18sp; font_weight: bold }
                    Text("Its 128 photos move to the trash. You can restore them for thirty days.") { width: fill; soft_wrap: true; color: theme.colors.muted }
                    Row {
                        width: fill
                        gap: 8dp
                        justify: end
                        Button("Cancel") { styles: [Outlined]; on click { answer = "kept"; confirm = false } }
                        Button("Delete") {
                            styles: [Filled]
                            background: theme.colors.error
                            on click { answer = "deleted"; confirm = false }
                        }
                    }
                }
            }

            Modal {
                bind open <=> rename
                Column {
                    width: 380dp
                    max_width: 90%
                    gap: 12dp
                    padding: 22dp
                    corner_radius: 16dp
                    background: theme.colors.surface
                    semantics.role: dialog
                    semantics.label: "Rename the album"
                    Text("Rename the album") { font_size: 18sp; font_weight: bold }
                    TextInput { width: fill; styles: [Field]; semantics.label: "Album name"; bind value <=> name; on submitted { rename = false } }
                    Row {
                        width: fill
                        gap: 8dp
                        justify: end
                        Button("Done") { styles: [Filled]; enabled: !name.trim().is_empty(); on click { answer = "renamed to " + name; rename = false } }
                    }
                }
            }

            Sheet {
                bind open <=> sheet
                bind detent <=> detent
                detents: [40%, 90%]
                Column {
                    width: fill
                    height: fill
                    gap: 12dp
                    padding: { start: 20dp, end: 20dp, top: 10dp, bottom: 20dp }
                    corner_radius: 20dp
                    background: theme.colors.surface
                    semantics.role: dialog
                    semantics.label: "Share"
                    Row {
                        width: fill
                        justify: center
                        Column { width: 40dp; height: 5dp; corner_radius: 3dp; background: theme.colors.outline }
                    }
                    Text("Share") { font_size: 18sp; font_weight: bold }
                    Text("Drag the grabber up for more, or down to close.") { color: theme.colors.muted }
                    for who in ["Ada", "Grace", "Alan", "Edsger", "Barbara", "Donald"] key who {
                        Row {
                            width: fill
                            gap: 10dp
                            align: center
                            Stack { width: 32dp; height: 32dp; corner_radius: 16dp; background: theme.colors.primary }
                            Text(who) { width: fill }
                        }
                    }
                    Button("Close") { styles: [Outlined]; on click { sheet = false } }
                }
            }

            Sheet {
                bind open <=> side
                edge: trailing
                Column {
                    width: 300dp
                    height: fill
                    gap: 12dp
                    padding: 20dp
                    background: theme.colors.surface
                    semantics.role: dialog
                    semantics.label: "Filters"
                    Text("Filters") { font_size: 18sp; font_weight: bold }
                    CheckBox("Only favourites") { checked: true }
                    CheckBox("Include videos")
                    CheckBox("Shared with me")
                    Button("Apply") { styles: [Filled]; on click { side = false } }
                }
            }

            Sheet {
                bind open <=> banner
                edge: top
                Row {
                    width: fill
                    gap: 12dp
                    align: center
                    padding: 16dp
                    background: #0ca678
                    semantics.role: dialog
                    semantics.label: "Backup finished"
                    Text("Backup finished: 1,204 photos are safe.") { width: fill; color: #ffffff; font_weight: semibold }
                    Button("OK") { color: #ffffff; background: #ffffff33; corner_radius: 8dp; on click { banner = false } }
                }
            }
        }
    }
}
