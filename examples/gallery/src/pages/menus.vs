// Menus: off a button, at the pointer, along a menu bar, and a popover of
// richer content. Each reports the item picked.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

export component MenusPage {
    state picked = "nothing yet"

    view {
        Page {
            page: Route::menus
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
                caption: "A popup of any content anchored to a node, with an arrow toward it. It takes the focus and gives it back when closed; a click outside closes it."
                PopoverSample { label: "Sharing" }
            }
            Note { text: "Popups, menus and tooltips are Rust widgets in viso::widgets; .vs does not name them yet, so these come through the samples package." }
        }
    }
}
