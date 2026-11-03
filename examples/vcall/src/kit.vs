// The pieces every page shares: the app's colors, a rule, an icon button,
// a settings-style row, a page title bar and the looks of rows and fields.

// The app's green.
export const ACCENT: Color = #1fae64
// The user's own bubbles: a deeper green that white text reads on.
export const MINE: Color = #178c4f
// The rail of sections on a wide window, dark in either scheme.
export const RAIL: Color = #1f2226
// A selected row: the green, faint.
export const PICKED: Color = #1fae6426
// What lies over a row under the pointer, and while pressed: a gray that
// reads on light and dark alike.
export const HOVER: Color = #8080801c
export const PRESS: Color = #80808033
// The red of unread counts.
export const ALERT: Color = #f04a3e

// A thin rule between rows, indented by `inset`.
export component Divider {
    input inset: Dp = 0dp

    view {
        Row {
            width: fill
            padding: EdgeInsets { start: inset }
            Column { width: fill; height: 1dp; background: theme.colors.outline; opacity: 0.6 }
        }
    }
}

// A square icon that does something when pressed.
export component IconButton {
    input icon: SvgAsset
    input label: String
    input size: Dp = 22dp
    input tint: Option<Color> = Option::None
    event pressed()

    view {
        Stack {
            styles: [Tappable]
            width: size + 14dp
            height: size + 14dp
            corner_radius: 8dp
            content_align: Alignment2D::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: label
            on click { emit pressed() }
            Svg(icon) {
                width: size
                height: size
                tint: Option::Some(match tint {
                    Option::Some(c) => c
                    Option::None => theme.colors.foreground
                })
            }
        }
    }
}

// A row of a settings-like list: an icon in a tile, a title, a value or
// a control at the end, and a chevron when it leads somewhere.
export component ListRow {
    input icon: SvgAsset
    input tile: Color = ACCENT
    input title: String
    input value: String = ""
    input chevron: Bool = true
    event pressed()

    view {
        Row {
            styles: [Pressable]
            width: fill
            gap: 14dp
            padding: EdgeInsets { start: 16dp, end: 14dp, top: 12dp, bottom: 12dp }
            align: Align::center
            focusable: true
            cursor: Cursor::pointer
            semantics.role: Role::button
            semantics.label: title
            on click { emit pressed() }
            Stack {
                width: 30dp
                height: 30dp
                corner_radius: 8dp
                background: tile
                content_align: Alignment2D::center
                Svg(icon) { width: 18dp; height: 18dp; tint: Option::Some(#ffffff) }
            }
            Text(title) { width: fill; font_size: 15sp }
            if value != "" {
                Text(value) { font_size: 14sp; color: theme.colors.muted }
            }
            slot
            if chevron {
                Svg(asset("icons/chevron.svg")) { width: 16dp; height: 16dp; tint: Option::Some(theme.colors.muted) }
            }
        }
    }
}

// A group of rows on a card.
export component Group {
    input title: String = ""

    view {
        Column {
            width: fill
            gap: 6dp
            if title != "" {
                Text(title) {
                    font_size: 13sp
                    color: theme.colors.muted
                    margin: EdgeInsets { start: 16dp }
                }
            }
            Column {
                width: fill
                corner_radius: 12dp
                background: theme.colors.background
                clip: true
                slot
            }
        }
    }
}

// A page's title bar: a back button when it has somewhere to go back to,
// the title and its subtitle centered, tools at the end.
export component TitleBar {
    input title: String
    input subtitle: String = ""
    input back: Bool = false
    input back_label: String = ""
    event backed()

    view {
        Stack {
            width: fill
            height: 56dp
            padding: EdgeInsets { start: 8dp, end: 8dp }
            background: theme.colors.surface
            content_align: Alignment2D::center
            Row {
                width: fill
                height: fill
                align: Align::center
                gap: 2dp
                if back {
                    KeyShortcut {
                        chord: KeyChord { key: Key::escape }
                        scope: ShortcutScope::window
                        on triggered { emit backed() }
                    }
                    IconButton {
                        icon: asset("icons/back.svg")
                        label: back_label
                        on pressed { emit backed() }
                    }
                }
                Row { width: fill }
                slot tools
            }
            Column {
                align: Align::center
                gap: 1dp
                max_width: 70%
                Text(title) {
                    font_size: 16sp
                    font_weight: FontWeight::semibold
                    max_lines: Option::Some(1)
                    overflow: TextOverflow::ellipsis
                    semantics.role: Role::heading
                    semantics.heading_level: 1
                }
                if subtitle != "" {
                    Text(subtitle) { font_size: 11sp; color: theme.colors.muted }
                }
            }
        }
    }
}

// A large title at the head of a list pane, with tools at its end.
export component PaneHeader {
    input title: String

    view {
        Row {
            width: fill
            height: 56dp
            padding: EdgeInsets { start: 16dp, end: 8dp }
            align: Align::center
            gap: 4dp
            Text(title) {
                width: fill
                font_size: 20sp
                font_weight: FontWeight::bold
                semantics.role: Role::heading
                semantics.heading_level: 1
            }
            slot tools
        }
    }
}

// What a pane shows when it has nothing to show.
export component Placeholder {
    input title: String
    input message: String = ""

    view {
        Column {
            width: fill
            height: fill
            gap: 12dp
            align: Align::center
            justify: Justify::center
            Svg(asset("logo.svg")) { width: 72dp; height: 72dp; opacity: 0.35 }
            Text(title) { font_size: 15sp; color: theme.colors.muted }
            if message != "" {
                Text(message) {
                    font_size: 13sp
                    color: theme.colors.muted
                    soft_wrap: true
                    max_width: 320dp
                    align: TextAlign::center
                }
            }
        }
    }
}

// Anything pressable lights faintly under the pointer and while pressed.
export style Pressable for Row {
    when hover {
        background: HOVER
    }
    when pressed {
        background: PRESS
    }
}

// An icon button lights as a row does.
export style Tappable for Stack {
    when hover {
        background: HOVER
    }
    when pressed {
        background: PRESS
    }
}

// A field on a well, ringed in green while it has the focus.
export style Well for TextInput {
    background: theme.colors.background
    corner_radius: 8dp
    padding: EdgeInsets { start: 12dp, end: 12dp, top: 9dp, bottom: 9dp }
    border: Border { width: 1dp, color: theme.colors.outline }

    when focused {
        border: Border { width: 1.5dp, color: ACCENT }
    }
}
