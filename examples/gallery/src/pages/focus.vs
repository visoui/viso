// Focus and keyboard: the order Tab follows, scopes that trap it, focus
// moved from code, autofocus and shortcuts.

import gallery::Route
import kit::{Page, Sample, Readout, Note, Filled, Outlined, Tonal, Field}

export component FocusPage {
    state trapped = false
    state first = ""
    state second = ""
    state saves = 0
    state finds = 0

    view {
        Page {
            page: Route::focus
            KeyShortcut {
                chord: KeyChord { key: Key::char('s'), primary: true }
                scope: ShortcutScope::window
                on triggered { saves += 1 }
            }
            KeyShortcut {
                chord: KeyChord { key: Key::char('k'), primary: true }
                scope: ShortcutScope::window
                on triggered { finds += 1; search.focus() }
            }
            Sample {
                title: "Tab order"
                caption: "Tab and Shift+Tab move through focusable nodes in source order, never reordered by layout, layers or direction. Composite widgets — tabs, radio groups, segmented controls, lists — are one stop and roam inside with the arrow keys. A keyboard focus draws the platform's ring."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Button("One") { styles: [Outlined] }
                    Button("Two") { styles: [Outlined] }
                    SegmentedControl {
                        width: 200dp
                        max_width: 100%
                        semantics.label: "Three"
                        Text("A")
                        Text("B")
                        Text("C")
                    }
                    Button("Four") { styles: [Outlined] }
                }
            }
            Sample {
                title: "Moved from code"
                caption: "A named node's focus() moves the focus there; Enter in the first field moves on to the second, as a sign-in form does."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    TextInput { width: 200dp; styles: [Field]; placeholder: "Email"; semantics.label: "Email"; bind value <=> first; on submitted { password.focus() } }
                    node password: TextInput { width: 200dp; styles: [Field]; placeholder: "Password"; secure: true; semantics.label: "Password"; bind value <=> second }
                    Button("Focus the email") { styles: [Tonal]; on click { email_again.focus() } }
                }
                node email_again: TextInput { width: 200dp; styles: [Field]; placeholder: "Or here"; semantics.label: "Another field" }
            }
            Sample {
                title: "A trap"
                caption: "A FocusScope with trap: true keeps Tab cycling inside it, as a dialog does; when it goes away the focus returns where it was. Turn it on and Tab around the box."
                Toggle("Trap the focus") { bind checked <=> trapped }
                FocusScope {
                    trap: trapped
                    Row {
                        gap: 10dp
                        padding: 12dp
                        corner_radius: 12dp
                        border: Border { width: 2dp, color: if trapped { theme.colors.primary } else { theme.colors.outline } }
                        Button("Inside 1") { styles: [Outlined] }
                        Button("Inside 2") { styles: [Outlined] }
                        Button("Inside 3") { styles: [Outlined] }
                    }
                }
            }
            Sample {
                title: "Shortcuts"
                caption: "A KeyShortcut is an invisible node that takes a chord: primary is Command on Apple systems and Control elsewhere. Scoped to the window these work anywhere on the page; scoped to their parent, only while the focus is inside it. Without modifiers they wait while a text field has the focus."
                Wrap {
                    gap: 10dp
                    row_gap: 10dp
                    align: Align::center
                    Readout { label: "primary+S"; value: "{saves}" }
                    Readout { label: "primary+K"; value: "{finds}" }
                    node search: SearchField { width: 220dp; placeholder: "primary+K lands here"; label: "Search" }
                }
            }
            Note { text: "Every interactive widget answers Space and Enter as a click; there is no positive tab index, so to change the order change the source. A node's on focus and on blur handlers are not delivered yet." }
        }
    }
}
