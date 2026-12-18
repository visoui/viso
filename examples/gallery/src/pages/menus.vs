// Menus: off an anchor, at the pointer, round the pointer in a ring, along
// a menu bar, a popover of richer content, a command palette and the editor
// of its shortcut. Each
// item reports its pick; the
// popover is a `Popup` whose first child, a button, opens the card after
// it; the palette is a layer over the window, outside the page's scroll.

import gallery::Route
import kit::{Page, Sample, Readout, Note}

fn ring_action(at: U32) -> String {
    if at == 0 { "Reply" } else if at == 1 { "Forward" } else if at == 2 { "Archive" } else { "Flag" }
}

export component MenusPage {
    state picked = "nothing yet"
    state sharing = false
    state ruler = false
    state sidebar = true
    state status_bar = false
    state palette = false
    state palette_chord: Option<KeyChord> = Some(KeyChord { key: Key::char('k'), primary: true })

    view {
        Stack {
            width: fill
            height: fill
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
                            Svg(asset("icons/chevron.svg")) {
                                width: 14dp
                                height: 14dp
                                rotation: 90deg
                                tint: theme.colors.muted
                            }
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
                            on triggered {
                                picked = if ruler { "Show ruler: on" } else { "Show ruler: off" }
                            }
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
                            Text("Right-click or long-press here") {
                                font_size: 14sp
                                font_weight: semibold
                            }
                            Text("A context menu opens where you ask for it") {
                                font_size: 12sp
                                color: theme.colors.muted
                            }
                        }
                        MenuItem("Open") { on triggered { picked = "Open" } }
                        MenuItem("Rename") { on triggered { picked = "Rename" } }
                        MenuItem("Duplicate") { on triggered { picked = "Duplicate" } }
                        Separator {}
                        MenuItem("Move to Trash") { on triggered { picked = "Move to Trash" } }
                    }
                }
                Sample {
                    title: "Radial menu"
                    caption: "A RadialMenu opens its items in a ring round the press — a secondary click, a long press or the Menu key. Flick toward a wedge and let go, or click one; the arrows walk the ring."
                    RadialMenu {
                        width: fill
                        height: 220dp
                        label: "Message actions"
                        items: [
                            RadialChoice { label: "Reply" },
                            RadialChoice { label: "Forward" },
                            RadialChoice { label: "Archive" },
                            RadialChoice { label: "Flag" },
                            RadialChoice { label: "Delete", enabled: false },
                        ]
                        on selected_changed(e) { picked = ring_action(e.value) }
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
                            semantics.label: "Radial menu area"
                            Text("Right-click or long-press here") {
                                font_size: 14sp
                                font_weight: semibold
                            }
                            Text("The ring opens round where you press") {
                                font_size: 12sp
                                color: theme.colors.muted
                            }
                        }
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
                                MenuItem("About the gallery") {
                                    on triggered { picked = "About the gallery" }
                                }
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
                Sample {
                    title: "Command palette"
                    caption: "A CommandPalette lists its commands over the window and narrows them as you type, by a fuzzy match on the category and title, the letters matched lit and those run lately first. Up and Down move the highlight, Enter or a click runs it, Escape or a press outside closes it. A command's shortcut runs it anywhere in the window, and triggered reports the id of the one run. The shortcut set below opens it too."
                    Row {
                        gap: 10dp
                        align: center
                        Button("Open the palette") { on click { palette = true } }
                        Readout {
                            label: "sidebar"
                            value: if sidebar { "shown" } else { "hidden" }
                        }
                        Readout { label: "ruler"; value: if ruler { "shown" } else { "hidden" } }
                    }
                    KeyShortcut {
                        chord: palette_chord ?? KeyChord { key: Key::char('k'), primary: true }
                        scope: ShortcutScope::window
                        on triggered { palette = true }
                    }
                }
                Sample {
                    title: "Shortcut editor"
                    caption: "A HotkeyEditor records a key chord: press it, then the keys — a modifier alone does not count. Escape keeps the old chord; Backspace or Delete clears it. This one sets the shortcut that opens the command palette; cleared, Ctrl+K (⌘K) does."
                    Row {
                        gap: 10dp
                        align: center
                        HotkeyEditor {
                            label: "Palette shortcut"
                            bind chord <=> palette_chord
                        }
                        Readout {
                            label: "palette shortcut"
                            value: match palette_chord {
                                Some(_) => "set"
                                None => "default"
                            }
                        }
                    }
                }
                Note {
                    text: "Each item reports its pick with on triggered; a check item's bind checked writes its new state back, and radio: true makes one of a section's items a radio item."
                }
            }

            CommandPalette {
                bind open <=> palette
                label: "Gallery commands"
                placeholder: "Type a command"
                commands: [
                    PaletteCommand {
                        id: "view.sidebar",
                        title: "Toggle Sidebar",
                        category: "View",
                        shortcut: Some(KeyChord { key: Key::char('b'), primary: true, shift: true })
                    },
                    PaletteCommand {
                        id: "view.status_bar",
                        title: "Toggle Status Bar",
                        category: "View"
                    },
                    PaletteCommand {
                        id: "view.ruler",
                        title: "Toggle Ruler",
                        category: "View",
                        shortcut: Some(KeyChord { key: Key::char('r'), primary: true, shift: true })
                    },
                    PaletteCommand { id: "edit.cut", title: "Cut", category: "Edit" },
                    PaletteCommand { id: "edit.copy", title: "Copy", category: "Edit" },
                    PaletteCommand { id: "edit.paste", title: "Paste", category: "Edit" },
                    PaletteCommand { id: "share.mail", title: "Share by Mail", category: "Share" },
                    PaletteCommand {
                        id: "file.delete",
                        title: "Delete",
                        category: "File",
                        enabled: false
                    },
                ]
                on triggered(id) {
                    picked = "palette: " + id
                    if id == "view.sidebar" { sidebar = !sidebar }
                    if id == "view.status_bar" { status_bar = !status_bar }
                    if id == "view.ruler" { ruler = !ruler }
                }
            }
        }
    }
}
