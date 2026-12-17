// Menus: off a button, at the pointer, along a menu bar, and a popover of
// richer content. Each menu reports the item picked; the popover is a
// `Popup` whose first child, a button, opens the card after it.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

export component MenusPage {
    state picked = "nothing yet"
    state sharing = false

    view {
        Page {
            page: menus
            Readout { label: "last picked"; value: picked }
            Sample {
                title: "Menu button"
                caption: "A button that opens a menu under it: items with shortcuts, a check, a submenu and a disabled item. The arrow keys move through it, Right opens the submenu, typing jumps to an item, Escape closes it and focus returns to the button."
                Row {
                    gap: 12dp
                    MenuButtonSample { label: "Edit"; on chosen(item) { picked = item } }
                }
            }
            Sample {
                title: "Context menu"
                caption: "A secondary click, a long press or the Menu key opens it where it was asked for, flipped to stay on screen."
                ContextMenuSample { width: fill; height: 140dp; on chosen(item) { picked = item } }
            }
            Sample {
                title: "Menu bar"
                caption: "A window's menus in a bar: click one or press Alt with its underlined letter, then move across with Left and Right. On macOS an app's own bar goes to the system menu bar instead; this one is drawn in the window to show it."
                MenuBarSample { width: fill; height: 160dp; on chosen(item) { picked = item } }
            }
            Sample {
                title: "Popover"
                caption: "A Popup's first child is its anchor and the rest its content, shown against the anchor while open: here below it from its leading edge, with an arrow toward its middle. Opening takes the focus into it and closing gives it back; a press outside or Escape closes it."
                Popup {
                    placement: Placement::bottom_start
                    arrow: theme.colors.background
                    bind open <=> sharing
                    Button("Sharing") { on click { sharing = !sharing } }
                    Column {
                        width: 240dp
                        gap: 8dp
                        padding: 14dp
                        corner_radius: 12dp
                        background: theme.colors.background
                        shadow: { y: 6dp, blur: 20dp, color: #00000030 }
                        Text("Shared with 3 people") { font_size: 14sp; font_weight: semibold }
                        Text("Anyone with the link can view. Only editors can change it.") {
                            width: fill
                            font_size: 12sp
                            soft_wrap: true
                            color: theme.colors.muted
                        }
                        Button("Done") { on click { sharing = false } }
                    }
                }
            }
            Note { text: "Menus are Rust widgets in viso::widgets; .vs does not name them yet, so these come through the samples package." }
        }
    }
}
