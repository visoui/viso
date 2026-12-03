// A mini program in a window of its own: a bar with its name and a capsule
// of a menu button and a close button, over the program. Each window holds
// its own state: a count kept in one is not the others'.

import kit::{tint, Filled, Tonal}

// The programs a window can hold.
export fn program_name(program: I64) -> String {
    match program {
        0 => "Weather"
        1 => "Tally"
        _ => "Notes"
    }
}

component Weather {
    view {
        Column {
            width: fill
            gap: 18dp
            align: Align::center
            padding: EdgeInsets { start: 20dp, end: 20dp, top: 28dp, bottom: 20dp }
            Text("☀️") { font_size: 64sp }
            Text("21°") { font_size: 56sp; font_weight: FontWeight::bold }
            Text("Clear, a light wind from the west") { color: theme.colors.muted }
            Row {
                width: fill
                gap: 8dp
                for day in ["Mon", "Tue", "Wed", "Thu", "Fri"] key day {
                    Column {
                        width: fill
                        gap: 6dp
                        align: Align::center
                        padding: 10dp
                        corner_radius: 10dp
                        background: theme.colors.surface
                        Text(day) { font_size: 12sp; color: theme.colors.muted }
                        Text("⛅") { font_size: 20sp }
                        Text("19°") { font_size: 13sp; font_weight: FontWeight::semibold }
                    }
                }
            }
        }
    }
}

component Tally {
    state count = 0

    view {
        Column {
            width: fill
            gap: 20dp
            align: Align::center
            padding: EdgeInsets { start: 20dp, end: 20dp, top: 48dp, bottom: 20dp }
            Text("{count}") { font_size: 72sp; font_weight: FontWeight::bold; color: tint(1) }
            Text("This window's own count: open another Tally and it starts at zero.") {
                width: fill
                align: TextAlign::center
                color: theme.colors.muted
                soft_wrap: true
            }
            Row {
                gap: 12dp
                Button("−") { styles: [Tonal]; min_width: 64dp; on click { count -= 1 } }
                Button("+") { styles: [Filled]; min_width: 64dp; on click { count += 1 } }
            }
        }
    }
}

component Notes {
    view {
        Column {
            width: fill
            gap: 10dp
            padding: 16dp
            for note in ["Buy oat milk", "Call the plumber about the kitchen tap", "Book the train to the coast", "Return the library books"] key note {
                Row {
                    width: fill
                    gap: 10dp
                    align: Align::center
                    padding: 12dp
                    corner_radius: 10dp
                    background: theme.colors.surface
                    Column { width: 8dp; height: 8dp; corner_radius: 4dp; background: tint(2) }
                    Text(note) { width: fill; soft_wrap: true }
                }
            }
        }
    }
}

export component MiniProgram {
    input program: I64

    view {
        Column {
            width: fill
            height: fill
            background: theme.colors.background
            Row {
                width: fill
                height: 48dp
                align: Align::center
                padding: EdgeInsets { start: 16dp, end: 10dp, top: 0dp, bottom: 0dp }
                border: Border { width: 1dp, color: theme.colors.outline }
                Text(program_name(program)) {
                    width: fill
                    font_size: 16sp
                    font_weight: FontWeight::semibold
                    semantics.role: Role::heading
                }
                Row {
                    height: 30dp
                    align: Align::center
                    corner_radius: 15dp
                    background: theme.colors.surface
                    border: Border { width: 1dp, color: theme.colors.outline }
                    node more: Row {
                        width: 40dp
                        height: fill
                        align: Align::center
                        justify: Justify::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: "Open the next mini program"
                        Text("•••") { font_size: 12sp; font_weight: FontWeight::bold }
                    }
                    Column { width: 1dp; height: 16dp; background: theme.colors.outline }
                    node close: Row {
                        width: 40dp
                        height: fill
                        align: Align::center
                        justify: Justify::center
                        focusable: true
                        cursor: Cursor::pointer
                        semantics.role: Role::button
                        semantics.label: "Close the mini program"
                        Text("✕") { font_size: 13sp; font_weight: FontWeight::bold }
                    }
                }
            }
            Scroll {
                width: fill
                height: fill
                Column {
                    width: fill
                    match program {
                        0 => { Weather {} }
                        1 => { Tally {} }
                        _ => { Notes {} }
                    }
                }
            }
        }
    }
}
