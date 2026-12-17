// Menus: off an anchor, at the pointer, along a menu bar, and a popover of
// richer content. Each item reports its pick; the popover is a `Popup`
// whose first child, a button, opens the card after it.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

export component MenusPage {
    state picked = "nothing yet"
    state sharing = false
    state ruler = false
    state sidebar = true
    state status_bar = false

    view {
        Page {
            page: menus
            Readout { label: "last picked"; value: picked }
            Sample {
                title: "Menu button"
                caption: "A Menu's first children are its anchor and its items the menu it opens below it: shortcuts, a check, a submenu — an item's own items — and a disabled item. The arrow keys move through it, Right opens the submenu, typing jumps to an item, Escape closes it and focus returns to the anchor."
                Menu {
                    Row {
                        gap: 6dp
                        align: center
                        padding: { start: 12dp, end: 8dp, top: 7dp, bottom: 7dp }
                        corner_radius: 8dp
                        background: theme.colors.surface
                        border: { width: 1dp, color: theme.colors.outline }
                        focusable: true
                        cursor: pointer
                        semantics.role: button
                        semantics.label: "Edit"
                        Text("Edit") { font_size: 14sp }
                        Svg(asset("icons/chevron.svg")) { width: 14dp; height: 14dp; rotation: 90deg; tint: theme.colors.muted }
                    }
                    MenuItem("Cut") {
                        shortcut: KeyChord { key: Key::char('x'), primary: true }
                        on triggered { picked = "Cut" }
                    }
                    MenuItem("Copy") {
                        shortcut: KeyChord { key: Key::char('c'), primary: true }
                        on triggered { picked = "Copy" }
                    }
                    MenuItem("Paste") {
                        shortcut: KeyChord { key: Key::char('v'), primary: true }
                        on triggered { picked = "Paste" }
                    }
                    Separator {}
                    MenuItem("Show ruler") {
                        bind checked <=> ruler
                        on triggered { picked = if ruler { "Show ruler: on" } else { "Show ruler: off" } }
                    }
                    MenuItem("Share") {
                        MenuItem("Mail") { on triggered { picked = "Mail" } }
                        MenuItem("Messages") { on triggered { picked = "Messages" } }
                    }
                    Separator {}
                    MenuItem("Delete") { enabled: false }
                }
            }
            Sample {
                title: "Context menu"
                caption: "A ContextMenu's content opens its items where it was asked for — a secondary click, a long press or the Menu key — flipped to stay on screen."
                ContextMenu {
                    width: fill
                    height: 140dp
                    Column {
                        width: fill
                        height: fill
                        gap: 4dp
                        align: center
                        justify: center
                        corner_radius: 10dp
                        background: theme.colors.background
                        border: { width: 1dp, color: theme.colors.outline }
                        semantics.role: group
                        semantics.label: "Context menu area"
                        Text("Right-click or long-press here") { font_size: 14sp; font_weight: semibold }
                        Text("A context menu opens where you ask for it") { font_size: 12sp; color: theme.colors.muted }
                    }
                    MenuItem("Open") { on triggered { picked = "Open" } }
                    MenuItem("Rename") { on triggered { picked = "Rename" } }
                    MenuItem("Duplicate") { on triggered { picked = "Duplicate" } }
                    Separator {}
                    MenuItem("Move to Trash") { on triggered { picked = "Move to Trash" } }
                }
            }
            Sample {
                title: "Menu bar"
                caption: "A window's menus in a MenuBar, each item a title and its items the menu below it: click one or press Alt with its underlined letter, then move across with Left and Right. On macOS an app's own bar goes to the system menu bar instead; this one is drawn in the window to show it."
                Column {
                    width: fill
                    height: 160dp
                    corner_radius: 10dp
                    clip: true
                    background: theme.colors.background
                    border: { width: 1dp, color: theme.colors.outline }
                    MenuBar {
                        MenuItem("&File") {
                            MenuItem("New") {
                                shortcut: KeyChord { key: Key::char('n'), primary: true }
                                on triggered { picked = "New" }
                            }
                            MenuItem("Open…") {
                                shortcut: KeyChord { key: Key::char('o'), primary: true }
                                on triggered { picked = "Open…" }
                            }
                            MenuItem("Open Recent") {
                                MenuItem("notes.md") { on triggered { picked = "notes.md" } }
                                MenuItem("todo.md") { on triggered { picked = "todo.md" } }
                            }
                            Separator {}
                            MenuItem("Save") {
                                shortcut: KeyChord { key: Key::char('s'), primary: true }
                                on triggered { picked = "Save" }
                            }
                        }
                        MenuItem("&Edit") {
                            MenuItem("Undo") {
                                shortcut: KeyChord { key: Key::char('z'), primary: true }
                                on triggered { picked = "Undo" }
                            }
                            Separator {}
                            MenuItem("Cut") { on triggered { picked = "Cut" } }
                            MenuItem("Copy") { on triggered { picked = "Copy" } }
                            MenuItem("Paste") { on triggered { picked = "Paste" } }
                        }
                        MenuItem("&View") {
                            MenuItem("Sidebar") { bind checked <=> sidebar }
                            MenuItem("Status bar") { bind checked <=> status_bar }
                            Separator {}
                            MenuItem("Zoom in") { on triggered { picked = "Zoom in" } }
                            MenuItem("Zoom out") { on triggered { picked = "Zoom out" } }
                        }
                        MenuItem("&Help") {
                            MenuItem("About the gallery") { on triggered { picked = "About the gallery" } }
                        }
                    }
                    Column {
                        width: fill
                        height: fill
                        align: center
                        justify: center
                        background: theme.colors.surface
                        Text("Untitled document") { font_size: 13sp; color: theme.colors.muted }
                    }
                }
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
            Note { text: "Each item reports its pick with on triggered; a check item's bind checked writes its new state back, and radio: true makes one of a section's items a radio item." }
        }
    }
}
