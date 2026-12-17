// Buttons: the variants a design system gives them, a disabled state, the
// access keys that press them from the keyboard, buttons that are icons, a
// split button and a speed dial.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Tonal, Outlined, Plain}

// An icon that is a button: a role, a name, and the keyboard's path to it.
component IconButton {
    input icon: SvgAsset
    input label: String
    event pressed()

    view {
        Stack {
            width: 40dp
            height: 40dp
            content_align: center
            corner_radius: 20dp
            background: theme.colors.background
            border: { width: 1dp, color: theme.colors.outline }
            focusable: true
            cursor: pointer
            semantics.role: button
            semantics.label: label
            styles: [Round]
            on click { emit pressed() }
            Svg(icon) {
                width: 20dp
                height: 20dp
                tint: theme.colors.foreground
            }
        }
    }
}

// The speed dial's action at `at`.
fn dial_action(at: U32) -> String {
    if at == 0 { "Photo" } else if at == 1 { "Note" } else { "Reminder" }
}

fn format_tool(at: U32) -> String {
    if at == 0 {
        "Bold"
    } else if at == 1 {
        "Italic"
    } else if at == 2 {
        "Underline"
    } else if at == 3 {
        "Link"
    } else if at == 4 {
        "Quote"
    } else {
        "Code"
    }
}

export component ButtonsPage {
    state last = "nothing yet"
    state presses = 0
    state enabled = false
    state saved = 0
    state discarded = 0

    action pressed(what: String) {
        last = what
        presses += 1
    }

    view {
        Page {
            page: buttons
            Sample {
                title: "Variants"
                caption: "One button, four looks: the styles Filled, Tonal, Outlined and Plain restyle the same Button, lighting under the pointer and while pressed. The last is the framework's own."
                Wrap {
                    width: fill
                    gap: 10dp
                    row_gap: 10dp
                    align: center
                    Button("Filled") { styles: [Filled]; on click { pressed("Filled") } }
                    Button("Tonal") { styles: [Tonal]; on click { pressed("Tonal") } }
                    Button("Outlined") { styles: [Outlined]; on click { pressed("Outlined") } }
                    Button("Plain") { styles: [Plain]; on click { pressed("Plain") } }
                    Button("Default") { on click { pressed("Default") } }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "Last pressed"; value: last }
                    Readout { label: "Presses"; value: "{presses}" }
                }
            }
            Sample {
                title: "Disabled"
                caption: "enabled: false makes a button inert: it takes no pointer or keyboard input, leaves the Tab order, reads as disabled to assistive technology, and turns on the style's when disabled."
                Toggle("Enable the buttons") { bind checked <=> enabled }
                Wrap {
                    width: fill
                    gap: 10dp
                    row_gap: 10dp
                    Button("Filled") { styles: [Filled]; enabled: enabled; on click { pressed("Filled, enabled") } }
                    Button("Tonal") { styles: [Tonal]; enabled: enabled; on click { pressed("Tonal, enabled") } }
                    Button("Outlined") { styles: [Outlined]; enabled: enabled; on click { pressed("Outlined, enabled") } }
                    Button("Plain") { styles: [Plain]; enabled: enabled; on click { pressed("Plain, enabled") } }
                }
            }
            Sample {
                title: "Access keys"
                caption: "access_key gives a button a key: off Apple systems, Alt with it presses the button, and while Alt is held the key's letter is underlined in the label."
                Row {
                    gap: 10dp
                    Button("Save") { styles: [Filled]; access_key: "s"; on click { saved += 1 } }
                    Button("Discard") { styles: [Outlined]; access_key: "d"; on click { discarded += 1 } }
                }
                Wrap {
                    gap: 8dp
                    row_gap: 8dp
                    Readout { label: "Saved"; value: "{saved}" }
                    Readout { label: "Discarded"; value: "{discarded}" }
                }
                Note { text: "On macOS and iOS, Option types characters, so access keys stay off there; Alt+S and Alt+D press these buttons on Windows, Linux and the web." }
            }
            Sample {
                title: "Icon buttons"
                caption: "A Stack holding an icon becomes a button with a role, a name and focusable: true; its click runs from a tap, from Enter or Space, and from assistive technology alike."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: center
                    IconButton { icon: asset("icons/heart.svg"); label: "Like"; on pressed { pressed("Like") } }
                    IconButton { icon: asset("icons/share.svg"); label: "Share"; on pressed { pressed("Share") } }
                    IconButton { icon: asset("icons/download.svg"); label: "Download"; on pressed { pressed("Download") } }
                    IconButton { icon: asset("icons/trash.svg"); label: "Delete"; on pressed { pressed("Delete") } }
                    Wrap {
                        gap: 8dp
                        row_gap: 8dp
                        align: center
                        padding: { start: 14dp, end: 18dp, top: 9dp, bottom: 9dp }
                        corner_radius: 20dp
                        background: theme.colors.primary
                        focusable: true
                        cursor: pointer
                        ripple: true
                        semantics.role: button
                        semantics.label: "New message"
                        on click { pressed("New message") }
                        Svg(asset("icons/plus.svg")) {
                            width: 18dp
                            height: 18dp
                            tint: theme.colors.on_primary
                        }
                        Text("New message") {
                            color: theme.colors.on_primary
                            font_weight: semibold
                        }
                    }
                }
                Note { text: "The last one has ripple: true: a press spreads ink from where it landed, as Android's buttons do." }
            }
            Sample {
                title: "Shapes and sizes"
                caption: "Padding, corner radius and font size are ordinary properties of the button, so a pill, a compact button and a wide call to action are one widget."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: center
                    Button("Pill") { styles: [Filled]; corner_radius: 50%; on click { pressed("Pill") } }
                    Button("Compact") {
                        styles: [Tonal]
                        font_size: 12sp
                        padding: { start: 10dp, end: 10dp, top: 4dp, bottom: 4dp }
                        on click { pressed("Compact") }
                    }
                    Button("Get started") {
                        styles: [Filled]
                        font_size: 17sp
                        padding: { start: 28dp, end: 28dp, top: 14dp, bottom: 14dp }
                        corner_radius: 14dp
                        on click { pressed("Get started") }
                    }
                }
            }
            Sample {
                title: "Split button"
                caption: "A SplitButton runs its main action from its caption and opens the others from its chevron: its MenuItem and Separator children are the menu, below the whole button. Down on either half opens it with its first item lit."
                SplitButton("Save") {
                    on triggered { pressed("Save") }
                    MenuItem("Save as…") { on triggered { pressed("Save as…") } }
                    MenuItem("Save a copy") { on triggered { pressed("Save a copy") } }
                    Separator {}
                    MenuItem("Save all") { on triggered { pressed("Save all") } }
                }
                Readout { label: "Last pressed"; value: last }
            }
            Sample {
                title: "Speed dial"
                caption: "A SpeedDial is a floating button that opens its actions stacked above it, its plus turning into a cross; the one pressed is reported by its index, and Escape or a second press shuts it."
                Row {
                    width: fill
                    justify: end
                    SpeedDial("Create") {
                        actions: ["Photo", "Note", "Reminder"]
                        on selected_changed(e) { pressed(dial_action(e.value)) }
                    }
                }
                Readout { label: "Last pressed"; value: last }
            }
            Sample {
                title: "Toolbar"
                caption: "A Toolbar lays its tools out in a row and, as its width runs short, folds the least important into the list its more button opens; the tool pressed, in the row or the list, is reported by its index."
                Toolbar {
                    width: 300dp
                    label: "Format"
                    tools: [
                        ToolbarTool { label: "Bold", priority: 5 },
                        ToolbarTool { label: "Italic", priority: 4 },
                        ToolbarTool { label: "Underline", priority: 3 },
                        ToolbarTool { label: "Link", priority: 2 },
                        ToolbarTool { label: "Quote", priority: 1, enabled: false },
                        ToolbarTool { label: "Code" },
                    ]
                    on selected_changed(e) { pressed(format_tool(e.value)) }
                }
                Readout { label: "Last pressed"; value: last }
            }
        }
    }
}

// A round button that lights under the pointer and while pressed.
style Round for Stack {
    when hover {
        background: theme.colors.surface
    }
    when pressed {
        background: theme.colors.outline
    }
}
