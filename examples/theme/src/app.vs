// Theme: `theme` is the palette, type and shapes every control draws with;
// a view that reads it repaints when it changes, nothing is laid out again.
// A `style` is a named set of properties for a kind of node, here reading
// the theme, with `when` states for hover and press. The app picks a light
// or dark scheme, or lets the system's choice hold.

import viso::appearance::{prefer_light, prefer_dark, follow_system}

export style Primary for Button {
    background: theme.colors.primary
    color: theme.colors.on_primary
    corner_radius: 10dp
    padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
    transition.background: Transition { duration: 120ms }

    when hover {
        background: theme.colors.primary_hover
    }
}

export style Quiet for Button {
    background: #00000000
    color: theme.colors.foreground
    corner_radius: 10dp
    border: Border { width: 1dp, color: theme.colors.outline }
    padding: EdgeInsets { start: 16dp, end: 16dp, top: 9dp, bottom: 9dp }
}

// One color of the palette, named.
component Swatch {
    input name: String
    input color: Color

    view {
        Column {
            width: 96dp
            gap: 4dp
            Stack {
                width: fill
                height: 40dp
                corner_radius: 8dp
                background: color
                border: Border { width: 1dp, color: theme.colors.outline }
            }
            Text(name) { font_size: 11sp; color: theme.colors.muted }
        }
    }
}

export component Themed {
    computed scheme: String = match env.color_scheme {
        ColorScheme::light => "light"
        ColorScheme::dark => "dark"
    }

    view {
        Column {
            width: fill
            height: fill
            padding: 24dp
            gap: 16dp
            background: theme.colors.background
            Row {
                gap: 10dp
                align: Align::center
                Button("Light") { styles: [Quiet]; on click { prefer_light() } }
                Button("Dark") { styles: [Quiet]; on click { prefer_dark() } }
                Button("System") { styles: [Quiet]; on click { follow_system() } }
            }
            Text("The scheme is {scheme}.") { color: theme.colors.foreground }
            Wrap {
                width: fill
                gap: 12dp
                row_gap: 12dp
                Swatch { name: "primary"; color: theme.colors.primary }
                Swatch { name: "surface"; color: theme.colors.surface }
                Swatch { name: "background"; color: theme.colors.background }
                Swatch { name: "foreground"; color: theme.colors.foreground }
                Swatch { name: "muted"; color: theme.colors.muted }
                Swatch { name: "error"; color: theme.colors.error }
            }
            Button("A styled button") { styles: [Primary] }
        }
    }
}
