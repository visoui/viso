// Buttons: the variants a design system gives them, a disabled state, the
// access keys that press them from the keyboard, and buttons that are icons.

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
            content_align: Alignment2D::center
            corner_radius: 20dp
            background: theme.colors.background
            border: Border { width: 1dp, color: theme.colors.outline }
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            styles: [Round]
            on click { emit pressed() }
            Svg(icon) {
                width: 20dp
                height: 20dp
                tint: Option::Some(theme.colors.foreground)
            }
        }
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
            page: Route::buttons
            Sample {
                title: "Variants"
                caption: "One button, four looks: the styles Filled, Tonal, Outlined and Plain restyle the same Button, lighting under the pointer and while pressed. The last is the framework's own."
                Wrap {
                    width: fill
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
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
                    align: Align::center
                    IconButton { icon: asset("icons/heart.svg"); label: "Like"; on pressed { pressed("Like") } }
                    IconButton { icon: asset("icons/share.svg"); label: "Share"; on pressed { pressed("Share") } }
                    IconButton { icon: asset("icons/download.svg"); label: "Download"; on pressed { pressed("Download") } }
                    IconButton { icon: asset("icons/trash.svg"); label: "Delete"; on pressed { pressed("Delete") } }
                    Wrap {
                        gap: 8dp
                        row_gap: 8dp
                        align: Align::center
                        padding: EdgeInsets { start: 14dp, end: 18dp, top: 9dp, bottom: 9dp }
                        corner_radius: 20dp
                        background: theme.colors.primary
                        focusable: true
                        cursor: Cursor::pointer
                        ripple: true
                        semantics.role: Role::button
                        semantics.label: "New message"
                        on click { pressed("New message") }
                        Svg(asset("icons/plus.svg")) {
                            width: 18dp
                            height: 18dp
                            tint: Option::Some(theme.colors.on_primary)
                        }
                        Text("New message") {
                            color: theme.colors.on_primary
                            font_weight: FontWeight::semibold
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
                    align: Align::center
                    Button("Pill") { styles: [Filled]; corner_radius: 50%; on click { pressed("Pill") } }
                    Button("Compact") {
                        styles: [Tonal]
                        font_size: 12sp
                        padding: EdgeInsets { start: 10dp, end: 10dp, top: 4dp, bottom: 4dp }
                        on click { pressed("Compact") }
                    }
                    Button("Get started") {
                        styles: [Filled]
                        font_size: 17sp
                        padding: EdgeInsets { start: 28dp, end: 28dp, top: 14dp, bottom: 14dp }
                        corner_radius: 14dp
                        on click { pressed("Get started") }
                    }
                }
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
